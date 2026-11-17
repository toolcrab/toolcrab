//! The mixer's pure rules: which apps get a row and in what order, how a dragged value snaps,
//! what the keys do, texts and heights. No gpui, so all of it is tested.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::{Duration, Instant};

use toolcrab_platform::TapError;
use toolcrab_ui::tokens;

use crate::SortMode;
use crate::service::{AudioApp, MAX_VOLUME, snap_balance};

/// A dragged value this close to 100 % lands on 100 %.
pub const SNAP_ZONE: u16 = 3;
/// ← / → change the volume by this much; with ⇧ by `FINE_STEP`.
pub const STEP: i32 = 5;
pub const FINE_STEP: i32 = 1;
/// How often levels are read while the mixer is on screen (12.5 Hz).
pub const LEVEL_REFRESH: Duration = Duration::from_millis(80);
/// How often the mixer is redrawn while a level indicator moves (30 Hz).
pub const ANIMATION_FRAME: Duration = Duration::from_micros(33_333);
/// The mixer counts as hidden when it has not been drawn for this long (another tab, or the
/// popover closed); then it stops renewing the meters' lease.
pub const SHOWN_WITHIN: Duration = Duration::from_millis(250);
/// Levels below this show no indicator at all.
pub const LEVEL_SHOWN: f32 = 0.02;
/// The shortest indicator bar, as a share of the full height, so a quiet sound stays visible.
pub const MIN_BAR: f32 = 0.15;
/// The mixer grows up to this many rows; more rows scroll.
pub const MAX_VISIBLE_ROWS: usize = 8;

pub const MUTE_TOOLTIP: &str = "Mute (M)";
pub const UNMUTE_TOOLTIP: &str = "Unmute (M)";
pub const RESET_TOOLTIP: &str = "Reset to 100 % (R)";
pub const SLIDER_TOOLTIP: &str = "Volume (← → by 5, ⇧ by 1; ↑ ↓ select)";
pub const EMPTY_TEXT: &str = "No apps are using audio";
pub const BALANCE_TOOLTIP: &str = "Balance";
pub const BALANCE_RESET_TOOLTIP: &str = "Centre the balance";
pub const PERMISSION_TEXT: &str = "Toolcrab may not change app volumes. Allow it in System \
     Settings → Privacy & Security → Screen & System Audio Recording.";

/// The key that identifies a row: the bundle id, or the pid for an app without one.
pub fn row_key(app: &AudioApp) -> String {
    match &app.bundle_id {
        Some(bundle_id) => bundle_id.clone(),
        None => format!("pid:{}", app.pid),
    }
}

/// The icon of a device's transport.
pub fn transport_icon(transport: toolcrab_platform::Transport) -> toolcrab_ui::Lucide {
    use toolcrab_platform::Transport::*;
    use toolcrab_ui::Lucide;
    match transport {
        BuiltInSpeakers | Other => Lucide::Speaker,
        Headphones => Lucide::Headphones,
        Bluetooth => Lucide::Bluetooth,
        Usb => Lucide::Usb,
        Display => Lucide::Monitor,
        AirPlay => Lucide::Airplay,
        Virtual => Lucide::AudioLines,
        Aggregate => Lucide::Layers,
    }
}

/// One line of a device menu: the device (`None`: "System default"), its label, whether it is
/// the current choice, and whether it can be picked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuLine {
    pub uid: Option<String>,
    pub label: String,
    pub checked: bool,
    pub enabled: bool,
}

/// The menu of an app's device button: "System default", every device, and a saved device
/// that is not connected (checked, not pickable).
pub fn app_device_menu(
    devices: &[toolcrab_platform::OutputDevice],
    chosen: Option<&crate::service::AppOutput>,
) -> Vec<MenuLine> {
    let mut lines = vec![MenuLine {
        uid: None,
        label: "System default".into(),
        checked: chosen.is_none(),
        enabled: true,
    }];
    lines.extend(devices.iter().map(|device| MenuLine {
        uid: Some(device.uid.clone()),
        label: device.name.clone(),
        checked: chosen.is_some_and(|chosen| chosen.uid == device.uid),
        enabled: true,
    }));
    if let Some(chosen) = chosen.filter(|chosen| !chosen.connected) {
        lines.push(MenuLine {
            uid: Some(chosen.uid.clone()),
            label: format!("{} (not connected)", chosen.name),
            checked: true,
            enabled: false,
        });
    }
    lines
}

/// The menu of the system output picker: every device, the default checked.
pub fn default_device_menu(
    devices: &[toolcrab_platform::OutputDevice],
    default: Option<&str>,
) -> Vec<MenuLine> {
    devices
        .iter()
        .map(|device| MenuLine {
            uid: Some(device.uid.clone()),
            label: device.name.clone(),
            checked: default == Some(device.uid.as_str()),
            enabled: true,
        })
        .collect()
}

/// The tooltip of an app's device button.
pub fn app_device_tooltip(chosen: Option<&crate::service::AppOutput>) -> String {
    match chosen {
        None => "Plays on the system default — click to choose a device".into(),
        Some(chosen) if chosen.connected => format!("Plays on {}", chosen.name),
        Some(chosen) => format!(
            "{} is not connected; playing on the system default",
            chosen.name
        ),
    }
}

/// The rows in the user's order: the keys of `manual` that are shown now, in that order, then
/// the other shown rows in their `automatic` order. An empty `manual` keeps `automatic`.
pub fn with_manual_order(manual: &[String], automatic: &[String]) -> Vec<String> {
    let mut order: Vec<String> =
        manual
            .iter()
            .filter(|key| automatic.contains(key))
            .fold(Vec::new(), |mut order, key| {
                if !order.contains(key) {
                    order.push(key.clone());
                }
                order
            });
    order.extend(
        automatic
            .iter()
            .filter(|key| !order.contains(key))
            .cloned()
            .collect::<Vec<_>>(),
    );
    order
}

/// The list to save after the shown rows were put in `shown` order: those rows (without
/// rows that have no bundle id), then the saved keys of apps not shown now, so an app that
/// comes back keeps its place.
pub fn saved_order(shown: &[String], previous: &[String]) -> Vec<String> {
    let mut saved: Vec<String> = shown
        .iter()
        .filter(|key| !key.starts_with("pid:"))
        .cloned()
        .collect();
    saved.extend(
        previous
            .iter()
            .filter(|key| !shown.contains(key))
            .cloned()
            .collect::<Vec<_>>(),
    );
    saved
}

/// Only regular apps get a row; daemons and helpers without an owning app do not.
pub fn is_listed(app: &AudioApp) -> bool {
    app.has_owner
}

/// True when the app's setting differs from the default (volume changed, muted or off
/// centre).
fn is_changed(app: &AudioApp) -> bool {
    app.volume != 100 || app.muted || app.balance != 0
}

/// The row keys in display order. `previous` is the order already shown: its rows keep their
/// places for as long as the popover is open, rows of apps that quit drop out and new apps go
/// to the end. Nothing else moves a row (not sound, a volume change or a stream starting); the
/// level bars show what plays. Without `previous` (the mixer is shown for the first time in
/// this popover) the rows are sorted: changed or muted first, then apps with an open stream,
/// then by name (case-insensitive), then by key.
pub fn mixer_order(apps: &[AudioApp], previous: Option<&[String]>) -> Vec<String> {
    let mut listed: Vec<&AudioApp> = apps.iter().filter(|app| is_listed(app)).collect();
    listed.sort_by_cached_key(|app| {
        (
            !is_changed(app),
            !app.playing,
            app.name.to_lowercase(),
            row_key(app),
        )
    });
    let sorted: Vec<String> = listed.into_iter().map(row_key).collect();
    let Some(previous) = previous else {
        return sorted;
    };
    let mut order: Vec<String> = previous
        .iter()
        .filter(|key| sorted.contains(key))
        .cloned()
        .collect();
    for key in sorted {
        if !order.contains(&key) {
            order.push(key);
        }
    }
    order
}

/// In "playing apps first", an app stays in the playing group this long after it goes silent,
/// so pauses between tracks do not reshuffle the rows.
pub const AUDIBLE_HOLD: Duration = Duration::from_secs(5);
/// In "playing apps first", rows change groups at most this often.
pub const REGROUP_EVERY: Duration = Duration::from_secs(1);

pub const MUTE_ALL_TOOLTIP: &str = "Mute all sound";
pub const UNMUTE_ALL_TOOLTIP: &str = "Unmute all sound";
pub const NO_MUTE_CONTROL_TOOLTIP: &str = "This output device has no mute control";

/// How the mute-all button looks for an output mute state: (tooltip, muted look, disabled).
/// `None` = the device has no mute control: a disabled button that says so.
pub fn mute_all_button(output_muted: Option<bool>) -> (&'static str, bool, bool) {
    match output_muted {
        Some(true) => (UNMUTE_ALL_TOOLTIP, true, false),
        Some(false) => (MUTE_ALL_TOOLTIP, false, false),
        None => (NO_MUTE_CONTROL_TOOLTIP, false, true),
    }
}

pub const MIC_MUTE_TOOLTIP: &str = "Mute the microphone";
pub const MIC_UNMUTE_TOOLTIP: &str = "Unmute the microphone";
pub const NO_MIC_CONTROL_TOOLTIP: &str = "This input device has no mute control";

/// How the microphone button looks: (tooltip, muted look, disabled). `None` = the input device
/// has no mute control.
pub fn mic_button(input_muted: Option<bool>) -> (&'static str, bool, bool) {
    match input_muted {
        Some(true) => (MIC_UNMUTE_TOOLTIP, true, false),
        Some(false) => (MIC_MUTE_TOOLTIP, false, false),
        None => (NO_MIC_CONTROL_TOOLTIP, false, true),
    }
}

pub const SORT_ON_TOOLTIP: &str = "Playing apps first: on";
pub const SORT_OFF_TOOLTIP: &str = "Playing apps first: off";

pub fn sort_tooltip(mode: SortMode) -> &'static str {
    match mode {
        SortMode::ActiveFirst => SORT_ON_TOOLTIP,
        SortMode::Fixed => SORT_OFF_TOOLTIP,
    }
}

/// Group of a row in "playing apps first": 0 playing (heard within `AUDIBLE_HOLD`), 1 changed
/// or muted, 2 the rest. Playing wins over changed.
pub fn active_group(heard_recently: bool, app: &AudioApp) -> u8 {
    if heard_recently {
        0
    } else if is_changed(app) {
        1
    } else {
        2
    }
}

/// The mixer's row order for one popover, in either sort mode. Pure: the caller passes the
/// clock, which apps are audible now and whether a row control is held.
#[derive(Debug, Default)]
pub struct MixerOrder {
    /// The mode of the last call; `None` before the first.
    mode: Option<SortMode>,
    order: Vec<String>,
    /// When each app was last audible.
    heard_at: HashMap<String, Instant>,
    /// The group each row is shown in now ("playing apps first").
    groups: BTreeMap<String, u8>,
    regrouped_at: Option<Instant>,
}

impl MixerOrder {
    /// The row keys in display order now.
    /// - `Fixed`: as `mixer_order`: sorted at the first call (and when switched to), then fixed.
    /// - `ActiveFirst`: by `active_group`, then name, then key. Rows never move while `held` (a
    ///   slider or another row control is pressed; new rows go to the end meanwhile), and
    ///   groups change at most once per `REGROUP_EVERY`.
    ///
    /// Switching the mode sorts once at once.
    pub fn update(
        &mut self,
        mode: SortMode,
        apps: &[AudioApp],
        audible: &BTreeSet<String>,
        now: Instant,
        held: bool,
    ) -> &[String] {
        let switched = self.mode != Some(mode);
        self.mode = Some(mode);
        for key in audible {
            self.heard_at.insert(key.clone(), now);
        }
        match mode {
            SortMode::Fixed => {
                let previous = (!switched).then_some(self.order.as_slice());
                self.order = mixer_order(apps, previous);
            }
            SortMode::ActiveFirst if held && !switched => {
                self.order = mixer_order(apps, Some(&self.order));
            }
            SortMode::ActiveFirst => self.regroup(apps, now, switched),
        }
        &self.order
    }

    fn regroup(&mut self, apps: &[AudioApp], now: Instant, switched: bool) {
        let limited = !switched
            && self
                .regrouped_at
                .is_some_and(|at| now.saturating_duration_since(at) < REGROUP_EVERY);
        let mut groups = BTreeMap::new();
        let mut moved = false;
        let mut listed: Vec<(u8, String, String)> = Vec::new();
        for app in apps.iter().filter(|app| is_listed(app)) {
            let key = row_key(app);
            let heard = self
                .heard_at
                .get(&key)
                .is_some_and(|at| now.saturating_duration_since(*at) <= AUDIBLE_HOLD);
            let wanted = active_group(heard, app);
            let group = match self.groups.get(&key) {
                Some(&shown) if limited => shown,
                Some(&shown) => {
                    moved |= shown != wanted;
                    wanted
                }
                None => wanted,
            };
            groups.insert(key.clone(), group);
            listed.push((group, app.name.to_lowercase(), key));
        }
        if moved || switched {
            self.regrouped_at = Some(now);
        }
        listed.sort();
        self.groups = groups;
        self.order = listed.into_iter().map(|(_, _, key)| key).collect();
    }
}

/// The volume a dragged slider value stands for: rounded, kept in 0–200, and pulled to 100
/// within `SNAP_ZONE` on either side.
pub fn snap(value: f32) -> u16 {
    if !value.is_finite() {
        return 100;
    }
    let volume = value.round().clamp(0.0, f32::from(MAX_VOLUME)) as u16;
    if volume.abs_diff(100) <= SNAP_ZONE {
        100
    } else {
        volume
    }
}

/// `volume` moved by `delta` points (a key press), kept in 0–200. Keys do not snap, so ⇧→
/// from 100 reaches 101.
pub fn step(volume: u16, delta: i32) -> u16 {
    (i32::from(volume) + delta).clamp(0, i32::from(MAX_VOLUME)) as u16
}

/// The percent label, such as "85%".
pub fn percent_text(volume: u16) -> String {
    format!("{volume}%")
}

/// Above 100 % the sound is amplified (and can clip), so the slider turns orange.
pub fn is_boosted(volume: u16) -> bool {
    volume > 100
}

/// The reset button shows only when there is something to reset.
pub fn shows_reset(app: &AudioApp) -> bool {
    app.volume != 100 || app.muted
}

pub fn mute_tooltip(muted: bool) -> &'static str {
    if muted { UNMUTE_TOOLTIP } else { MUTE_TOOLTIP }
}

/// True when some tap was refused, which usually means the audio-capture permission is missing.
pub fn permission_refused(apps: &[AudioApp]) -> bool {
    apps.iter()
        .any(|app| matches!(app.tap_error, Some(TapError::Refused { .. })))
}

/// The selection after moving `delta` rows in `order`: none selected starts at the first row
/// (down) or the last (up); the ends do not wrap. A selection that is gone starts over.
pub fn move_selection(order: &[String], selected: Option<&str>, delta: isize) -> Option<String> {
    if order.is_empty() {
        return None;
    }
    let last = order.len() - 1;
    let index = match selected.and_then(|key| order.iter().position(|k| k == key)) {
        Some(index) => index.saturating_add_signed(delta).min(last),
        None if delta < 0 => last,
        None => 0,
    };
    Some(order[index].clone())
}

/// True while the section is on screen: it was drawn within `SHOWN_WITHIN`.
pub fn on_screen(since_drawn: Duration) -> bool {
    since_drawn < SHOWN_WITHIN
}

/// The indicator's movement repeats after this many seconds; every wave period divides it.
pub const BAR_LOOP: f32 = 6.0;

/// Two waves per bar, (period in seconds, phase in radians), different for each bar so the
/// bars move out of step.
const BAR_WAVES: [[(f32, f32); 2]; 3] = [
    [(0.75, 0.0), (2.0, 1.3)],
    [(0.6, 2.1), (1.5, 0.4)],
    [(1.0, 4.0), (1.2, 2.7)],
];

/// The time for `bar_heights` after `elapsed` since any fixed start: wrapped to `BAR_LOOP`,
/// so it keeps its precision however long the app runs.
pub fn bar_time(elapsed: Duration) -> f32 {
    (elapsed.as_secs_f64() % f64::from(BAR_LOOP)) as f32
}

/// The three bar heights of the level indicator at `time` seconds (shares of its full height,
/// left, middle, right), or `None` below `LEVEL_SHOWN`: a silent app shows no indicator. Each
/// bar swings between `MIN_BAR` and a top that grows with `level` (the smoothed level, 0..=1,
/// already on a decibel scale), so loud sound moves the bars widely and quiet sound barely.
pub fn bar_heights(level: f32, time: f32) -> Option<[f32; 3]> {
    if level.is_nan() || level < LEVEL_SHOWN {
        return None;
    }
    let level = level.min(1.0);
    let time = if time.is_finite() { time } else { 0.0 };
    Some(BAR_WAVES.map(|waves| {
        let wave: f32 = waves
            .iter()
            .map(|&(period, phase)| (std::f32::consts::TAU * time / period + phase).sin())
            .sum();
        // Two waves sum to -2..=2; the swing is 0..=1.
        let swing = 0.5 + wave / 4.0;
        MIN_BAR + (1.0 - MIN_BAR) * level * swing
    }))
}

/// Height of the mixer's header row (the sort button) and the gap under it.
pub const HEADER_HEIGHT: f32 = tokens::ICON_BUTTON + tokens::GAP;

/// Height of the mixer for `rows` rows (at most `MAX_VISIBLE_ROWS`, more scroll), with or
/// without the permission notice, below the header.
pub fn mixer_height(rows: usize, notice: bool) -> f32 {
    let list = match rows.min(MAX_VISIBLE_ROWS) {
        0 => tokens::EMPTY_STATE_HEIGHT,
        rows => rows as f32 * tokens::MIXER_ROW_HEIGHT + (rows - 1) as f32 * tokens::ROW_GAP,
    };
    let notice = if notice {
        tokens::NOTICE_HEIGHT + tokens::GAP
    } else {
        0.0
    };
    HEADER_HEIGHT + notice + list
}

/// The balance row under the header: one control high.
pub const BALANCE_ROW_HEIGHT: f32 = tokens::ICON_BUTTON;

/// The height the balance row adds to the mixer (with the gap below it) while it is shown.
pub fn balance_row_space(shown: bool) -> f32 {
    if shown {
        BALANCE_ROW_HEIGHT + tokens::GAP
    } else {
        0.0
    }
}

/// The balance button for the device's `balance`: `None` hides it (the device has none),
/// `Some(true)` marks it active (the balance is off centre).
pub fn balance_button(balance: Option<i32>) -> Option<bool> {
    balance.map(|balance| balance != 0)
}

/// The height an app's balance row adds to the list of rows (with the gap above it) while it
/// is shown.
pub fn app_balance_row_space(shown: bool) -> f32 {
    if shown {
        BALANCE_ROW_HEIGHT + tokens::ROW_GAP
    } else {
        0.0
    }
}

/// How a row's balance button shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RowBalanceButton {
    /// Shown even while the pointer is not over the row (else only on hover, to keep rows calm).
    pub always: bool,
    /// Highlighted: the balance is off centre.
    pub active: bool,
}

/// The balance button of `app`'s row, `open` when its balance row is shown: `None` when the
/// app cannot be controlled (like its device button).
pub fn row_balance_button(app: &AudioApp, open: bool) -> Option<RowBalanceButton> {
    let active = app.balance != 0;
    app.controllable.then_some(RowBalanceButton {
        always: active || open,
        active,
    })
}

/// The tooltip of a row's balance button: "Balance: Centre", "Balance: L 30".
pub fn row_balance_tooltip(balance: i32) -> String {
    format!(
        "{BALANCE_TOOLTIP}: {}",
        crate::service::balance_label(balance)
    )
}

/// The balance for a dragged slider value (-100..=100), whole and snapped to the centre.
pub fn balance_from_slider(value: f32) -> i32 {
    // `as` maps NaN to 0 and saturates; `snap_balance` clamps.
    snap_balance(value.round() as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(uid: &str, name: &str) -> toolcrab_platform::OutputDevice {
        toolcrab_platform::OutputDevice {
            uid: uid.into(),
            name: name.into(),
            transport: toolcrab_platform::Transport::Usb,
        }
    }

    #[test]
    fn device_menus_check_the_choice_and_show_a_missing_device() {
        let devices = [device("a", "Speakers"), device("b", "Desk")];
        let lines = app_device_menu(&devices, None);
        assert_eq!(lines.len(), 3);
        assert!(lines[0].checked && lines[0].uid.is_none(), "System default");
        let chosen = crate::service::AppOutput {
            uid: "b".into(),
            name: "Desk".into(),
            connected: true,
        };
        let lines = app_device_menu(&devices, Some(&chosen));
        assert!(!lines[0].checked && lines[2].checked);
        let gone = crate::service::AppOutput {
            uid: "c".into(),
            name: "Old".into(),
            connected: false,
        };
        let lines = app_device_menu(&devices, Some(&gone));
        assert_eq!(lines.len(), 4);
        assert_eq!(
            (lines[3].label.as_str(), lines[3].checked, lines[3].enabled),
            ("Old (not connected)", true, false)
        );
        assert!(app_device_tooltip(Some(&gone)).contains("not connected"));
        assert_eq!(app_device_tooltip(Some(&chosen)), "Plays on Desk");
        let system = default_device_menu(&devices, Some("a"));
        assert_eq!(system.iter().filter(|line| line.checked).count(), 1);
        assert!(default_device_menu(&[], None).is_empty());
        assert_eq!(
            transport_icon(toolcrab_platform::Transport::Headphones),
            toolcrab_ui::Lucide::Headphones
        );
    }

    fn list(keys: &[&str]) -> Vec<String> {
        keys.iter().map(|key| key.to_string()).collect()
    }

    #[test]
    fn the_manual_order_wins_and_new_apps_follow_in_the_automatic_order() {
        let automatic = list(&["music", "browser", "chat"]);
        assert_eq!(
            with_manual_order(&[], &automatic),
            automatic,
            "no manual order yet"
        );
        assert_eq!(
            with_manual_order(&list(&["chat", "music"]), &automatic),
            list(&["chat", "music", "browser"])
        );
        assert_eq!(
            with_manual_order(&list(&["gone", "browser", "browser"]), &automatic),
            list(&["browser", "music", "chat"]),
            "vanished and repeated keys do not show"
        );
        assert!(with_manual_order(&list(&["a"]), &[]).is_empty());
    }

    #[test]
    fn the_saved_order_keeps_vanished_apps_and_skips_rows_without_a_bundle_id() {
        assert_eq!(
            saved_order(
                &list(&["chat", "pid:42", "music"]),
                &list(&["gone", "music"])
            ),
            list(&["chat", "music", "gone"])
        );
        assert!(saved_order(&[], &[]).is_empty());
    }

    fn app(name: &str, bundle_id: Option<&str>) -> AudioApp {
        AudioApp {
            name: name.into(),
            bundle_id: bundle_id.map(Into::into),
            pid: 100,
            playing: false,
            audible: None,
            volume: 100,
            muted: false,
            balance: 0,
            controllable: true,
            reason: None,
            tap_error: None,
            has_owner: true,
            output: None,
        }
    }

    fn keys(list: &[&str]) -> Vec<String> {
        list.iter().map(|key| key.to_string()).collect()
    }

    #[test]
    fn row_key_is_the_bundle_id_or_the_pid() {
        assert_eq!(
            row_key(&app("Music", Some("com.apple.Music"))),
            "com.apple.Music"
        );
        let mut no_bundle = app("Tool", None);
        no_bundle.pid = 42;
        assert_eq!(row_key(&no_bundle), "pid:42");
    }

    #[test]
    fn only_apps_with_an_owner_are_listed() {
        let mut daemon = app("coreaudiod", Some("com.apple.audio.coreaudiod"));
        daemon.has_owner = false;
        let music = app("Music", Some("com.apple.Music"));
        assert_eq!(
            mixer_order(&[daemon, music], None),
            keys(&["com.apple.Music"])
        );
    }

    #[test]
    fn first_order_is_changed_then_open_stream_then_name_ignoring_case() {
        let mut stream_z = app("zoom-like", Some("z.stream"));
        stream_z.playing = true;
        let mut stream_c = app("chrome", Some("c.stream"));
        stream_c.playing = true;
        let mut quiet = app("Quiet", Some("q.changed"));
        quiet.volume = 40;
        let mut muted = app("muted", Some("m.muted"));
        muted.muted = true;
        let mut loud_and_playing = app("Boost", Some("b.changed"));
        loud_and_playing.volume = 150;
        loud_and_playing.playing = true;
        let plain_b = app("beta", Some("b.plain"));
        let plain_a = app("Alpha", Some("a.plain"));
        let apps = [
            plain_b,
            stream_z,
            plain_a,
            quiet,
            muted,
            stream_c,
            loud_and_playing,
        ];
        assert_eq!(
            mixer_order(&apps, None),
            keys(&[
                "b.changed",
                "m.muted",
                "q.changed",
                "c.stream",
                "z.stream",
                "a.plain",
                "b.plain"
            ])
        );
    }

    #[test]
    fn equal_names_are_ordered_by_key_so_the_order_is_stable() {
        let apps = [app("Same", Some("b.two")), app("Same", Some("a.one"))];
        assert_eq!(mixer_order(&apps, None), keys(&["a.one", "b.two"]));
        let swapped = [app("Same", Some("a.one")), app("Same", Some("b.two"))];
        assert_eq!(
            mixer_order(&swapped, None),
            keys(&["a.one", "b.two"]),
            "input order"
        );
    }

    #[test]
    fn a_shown_order_stays_through_level_stream_and_volume_changes() {
        let alpha = app("Alpha", Some("a"));
        let beta = app("Beta", Some("b"));
        let first = mixer_order(&[alpha.clone(), beta.clone()], None);
        assert_eq!(first, keys(&["a", "b"]));
        // Beta starts playing, becomes audible, gets a new volume and is muted.
        let mut changed = beta.clone();
        changed.playing = true;
        changed.audible = Some(true);
        changed.volume = 30;
        changed.muted = true;
        let mut quiet_alpha = alpha.clone();
        quiet_alpha.playing = false;
        assert_eq!(mixer_order(&[quiet_alpha, changed], Some(&first)), first);
    }

    #[test]
    fn new_apps_go_to_the_end_and_quit_apps_drop_out() {
        let previous = keys(&["gone", "b", "a"]);
        let mut playing_new = app("Aardvark", Some("new"));
        playing_new.playing = true;
        let apps = [app("Alpha", Some("a")), app("Beta", Some("b")), playing_new];
        assert_eq!(
            mixer_order(&apps, Some(&previous)),
            keys(&["b", "a", "new"])
        );
    }

    #[test]
    fn several_new_apps_are_appended_in_sorted_order() {
        let previous = keys(&["a"]);
        let mut changed = app("Zed", Some("z"));
        changed.volume = 50;
        let apps = [app("Alpha", Some("a")), app("Mid", Some("m")), changed];
        assert_eq!(mixer_order(&apps, Some(&previous)), keys(&["a", "z", "m"]));
    }

    #[test]
    fn the_next_popover_sorts_again() {
        let alpha = app("Alpha", Some("a"));
        let mut beta = app("Beta", Some("b"));
        beta.volume = 60;
        let shown = keys(&["a", "b"]);
        assert_eq!(
            mixer_order(&[alpha.clone(), beta.clone()], Some(&shown)),
            shown
        );
        assert_eq!(
            mixer_order(&[alpha, beta], None),
            keys(&["b", "a"]),
            "a new popover re-sorts"
        );
    }

    fn audible(list: &[&str]) -> BTreeSet<String> {
        list.iter().map(|key| key.to_string()).collect()
    }

    fn changed(name: &str, key: &str) -> AudioApp {
        let mut app = app(name, Some(key));
        app.volume = 50;
        app
    }

    #[test]
    fn active_first_groups_playing_then_changed_then_the_rest() {
        let apps = [
            app("beta", Some("b")),
            changed("Zed", "z"),
            app("Alpha", Some("a")),
            changed("Mid", "m"),
            app("Yak", Some("y")),
        ];
        let mut order = MixerOrder::default();
        let now = Instant::now();
        // Mid is both playing and changed: it is in the playing group.
        let shown = order.update(
            SortMode::ActiveFirst,
            &apps,
            &audible(&["y", "m"]),
            now,
            false,
        );
        assert_eq!(shown, keys(&["m", "y", "z", "a", "b"]));
        assert_eq!(active_group(true, &changed("x", "x")), 0);
        assert_eq!(active_group(false, &changed("x", "x")), 1);
        assert_eq!(active_group(false, &app("x", Some("x"))), 2);
    }

    #[test]
    fn a_silent_app_keeps_its_playing_group_for_five_seconds() {
        let apps = [app("Alpha", Some("a")), app("Beta", Some("b"))];
        let mut order = MixerOrder::default();
        let start = Instant::now();
        order.update(SortMode::ActiveFirst, &apps, &audible(&["b"]), start, false);
        let silent = audible(&[]);
        let at_hold = order.update(
            SortMode::ActiveFirst,
            &apps,
            &silent,
            start + AUDIBLE_HOLD,
            false,
        );
        assert_eq!(at_hold, keys(&["b", "a"]), "still playing at 5 s");
        let after = start + AUDIBLE_HOLD + Duration::from_millis(1);
        assert_eq!(
            order.update(SortMode::ActiveFirst, &apps, &silent, after, false),
            keys(&["a", "b"]),
            "back by name after 5 s"
        );
    }

    #[test]
    fn rows_do_not_move_while_a_control_is_held() {
        let apps = [app("Alpha", Some("a")), app("Beta", Some("b"))];
        let mut order = MixerOrder::default();
        let start = Instant::now();
        order.update(SortMode::ActiveFirst, &apps, &audible(&[]), start, false);
        let later = start + Duration::from_secs(10);
        let mut with_new = apps.to_vec();
        with_new.push(app("Aardvark", Some("new")));
        assert_eq!(
            order.update(
                SortMode::ActiveFirst,
                &with_new,
                &audible(&["b"]),
                later,
                true
            ),
            keys(&["a", "b", "new"]),
            "held: Beta stays, the new row goes to the end"
        );
        let released = later + Duration::from_millis(10);
        assert_eq!(
            order.update(
                SortMode::ActiveFirst,
                &with_new,
                &audible(&[]),
                released,
                false
            ),
            keys(&["b", "new", "a"]),
            "after release the groups apply"
        );
    }

    #[test]
    fn groups_change_at_most_once_per_second() {
        let apps = [
            app("Alpha", Some("a")),
            app("Beta", Some("b")),
            app("Cat", Some("c")),
        ];
        let mut order = MixerOrder::default();
        let start = Instant::now();
        order.update(SortMode::ActiveFirst, &apps, &audible(&[]), start, false);
        let first = start + Duration::from_secs(10);
        assert_eq!(
            order.update(SortMode::ActiveFirst, &apps, &audible(&["c"]), first, false),
            keys(&["c", "a", "b"])
        );
        let soon = first + REGROUP_EVERY - Duration::from_millis(1);
        assert_eq!(
            order.update(SortMode::ActiveFirst, &apps, &audible(&["b"]), soon, false),
            keys(&["c", "a", "b"]),
            "Beta must wait"
        );
        assert_eq!(
            order.update(
                SortMode::ActiveFirst,
                &apps,
                &audible(&[]),
                first + REGROUP_EVERY,
                false
            ),
            keys(&["b", "c", "a"]),
            "one second later Beta moves up"
        );
    }

    #[test]
    fn fixed_mode_is_todays_frozen_order() {
        let alpha = app("Alpha", Some("a"));
        let mut beta = app("Beta", Some("b"));
        let mut order = MixerOrder::default();
        let now = Instant::now();
        let first = order
            .update(
                SortMode::Fixed,
                &[alpha.clone(), beta.clone()],
                &audible(&["b"]),
                now,
                false,
            )
            .to_vec();
        assert_eq!(first, keys(&["a", "b"]), "audibility does not count");
        beta.volume = 10;
        let later = now + Duration::from_secs(20);
        assert_eq!(
            order.update(
                SortMode::Fixed,
                &[alpha, beta],
                &audible(&["b"]),
                later,
                false
            ),
            first
        );
    }

    #[test]
    fn switching_the_mode_sorts_once_at_once() {
        let alpha = app("Alpha", Some("a"));
        let beta = changed("Beta", "b");
        let apps = [alpha, beta];
        let mut order = MixerOrder::default();
        let now = Instant::now();
        order.update(SortMode::Fixed, &apps, &audible(&[]), now, false);
        assert_eq!(
            order.update(SortMode::ActiveFirst, &apps, &audible(&["a"]), now, true),
            keys(&["a", "b"]),
            "on: playing Alpha first, even with a control held"
        );
        assert_eq!(
            order.update(SortMode::Fixed, &apps, &audible(&["a"]), now, false),
            keys(&["b", "a"]),
            "off: today's sort (changed first), applied at once"
        );
        let later = now + Duration::from_secs(30);
        assert_eq!(
            order.update(SortMode::Fixed, &apps, &audible(&[]), later, false),
            keys(&["b", "a"]),
            "and fixed from then on"
        );
    }

    #[test]
    fn mute_all_button_for_on_off_and_no_mute_control() {
        assert_eq!(
            mute_all_button(Some(false)),
            ("Mute all sound", false, false)
        );
        assert_eq!(
            mute_all_button(Some(true)),
            ("Unmute all sound", true, false)
        );
        assert_eq!(
            mute_all_button(None),
            ("This output device has no mute control", false, true)
        );
    }

    #[test]
    fn mic_button_for_on_off_and_no_mute_control() {
        assert_eq!(
            mic_button(Some(false)),
            ("Mute the microphone", false, false)
        );
        assert_eq!(
            mic_button(Some(true)),
            ("Unmute the microphone", true, false)
        );
        assert_eq!(
            mic_button(None),
            ("This input device has no mute control", false, true)
        );
    }

    #[test]
    fn sort_tooltip_says_the_state() {
        assert_eq!(
            sort_tooltip(SortMode::ActiveFirst),
            "Playing apps first: on"
        );
        assert_eq!(sort_tooltip(SortMode::Fixed), "Playing apps first: off");
    }

    #[test]
    fn no_apps_give_no_rows() {
        assert!(mixer_order(&[], Some(&keys(&["a"]))).is_empty());
        assert!(mixer_order(&[], None).is_empty());
    }

    #[test]
    fn snap_pulls_values_within_three_points_to_100() {
        for value in [97.0, 98.4, 100.0, 102.6, 103.0] {
            assert_eq!(snap(value), 100, "{value}");
        }
        assert_eq!(snap(96.0), 96, "just outside below");
        assert_eq!(snap(104.0), 104, "just outside above");
        assert_eq!(snap(96.6), 100, "rounds to 97 first");
        assert_eq!(snap(103.6), 104, "rounds to 104 first");
    }

    #[test]
    fn snap_keeps_the_ends_and_clamps_out_of_range_values() {
        assert_eq!(snap(0.0), 0);
        assert_eq!(snap(200.0), 200);
        assert_eq!(snap(-5.0), 0);
        assert_eq!(snap(250.0), 200);
        assert_eq!(snap(f32::NAN), 100, "a broken value means no change");
        assert_eq!(snap(f32::INFINITY), 100);
    }

    #[test]
    fn step_moves_by_the_delta_and_stops_at_the_ends() {
        assert_eq!(step(100, STEP), 105);
        assert_eq!(step(100, -FINE_STEP), 99);
        assert_eq!(step(100, FINE_STEP), 101, "keys do not snap back to 100");
        assert_eq!(step(198, STEP), 200);
        assert_eq!(step(200, FINE_STEP), 200);
        assert_eq!(step(3, -STEP), 0);
        assert_eq!(step(0, -FINE_STEP), 0);
    }

    #[test]
    fn percent_text_and_boost_at_the_boundaries() {
        assert_eq!(percent_text(0), "0%");
        assert_eq!(percent_text(100), "100%");
        assert_eq!(percent_text(200), "200%");
        assert!(!is_boosted(100));
        assert!(is_boosted(101));
        assert!(!is_boosted(0));
    }

    #[test]
    fn reset_shows_only_when_something_differs_from_the_default() {
        let plain = app("A", Some("a"));
        assert!(!shows_reset(&plain));
        let mut quieter = plain.clone();
        quieter.volume = 99;
        assert!(shows_reset(&quieter));
        let mut louder = plain.clone();
        louder.volume = 101;
        assert!(shows_reset(&louder));
        let mut muted = plain;
        muted.muted = true;
        assert!(shows_reset(&muted), "muted at 100 %");
    }

    #[test]
    fn mute_tooltip_names_what_a_click_does() {
        assert_eq!(mute_tooltip(false), "Mute (M)");
        assert_eq!(mute_tooltip(true), "Unmute (M)");
    }

    #[test]
    fn only_a_refused_tap_means_a_missing_permission() {
        let mut refused = app("A", Some("a"));
        refused.tap_error = Some(TapError::Refused {
            step: "create the tap",
            status: 1,
        });
        let mut gone = app("B", Some("b"));
        gone.tap_error = Some(TapError::ProcessesGone);
        let fine = app("C", Some("c"));
        assert!(permission_refused(&[fine.clone(), refused]));
        assert!(!permission_refused(&[fine, gone]));
        assert!(!permission_refused(&[]));
    }

    #[test]
    fn selection_moves_within_the_rows_without_wrapping() {
        let order = keys(&["a", "b", "c"]);
        assert_eq!(move_selection(&order, None, 1).as_deref(), Some("a"));
        assert_eq!(move_selection(&order, None, -1).as_deref(), Some("c"));
        assert_eq!(move_selection(&order, Some("a"), 1).as_deref(), Some("b"));
        assert_eq!(
            move_selection(&order, Some("a"), -1).as_deref(),
            Some("a"),
            "top stays"
        );
        assert_eq!(
            move_selection(&order, Some("c"), 1).as_deref(),
            Some("c"),
            "bottom stays"
        );
        assert_eq!(
            move_selection(&order, Some("gone"), 1).as_deref(),
            Some("a")
        );
        assert_eq!(move_selection(&[], Some("a"), 1), None);
    }

    #[test]
    fn on_screen_until_not_drawn_for_a_quarter_second() {
        assert!(on_screen(Duration::ZERO));
        assert!(on_screen(SHOWN_WITHIN - Duration::from_millis(1)));
        assert!(!on_screen(SHOWN_WITHIN), "hidden");
        assert!(!on_screen(Duration::from_secs(10)));
    }

    /// Each bar's heights over one loop at `level`, sampled every 10 ms.
    fn bar_samples(level: f32) -> Vec<[f32; 3]> {
        (0..600)
            .map(|step| bar_heights(level, step as f32 * 0.01).unwrap())
            .collect()
    }

    fn range(samples: &[[f32; 3]], bar: usize) -> (f32, f32) {
        samples
            .iter()
            .fold((f32::MAX, f32::MIN), |(low, high), heights| {
                (low.min(heights[bar]), high.max(heights[bar]))
            })
    }

    fn mean(samples: &[[f32; 3]]) -> f32 {
        samples.iter().flatten().sum::<f32>() / (samples.len() * 3) as f32
    }

    #[test]
    fn silent_apps_show_no_indicator() {
        assert_eq!(bar_heights(0.0, 1.0), None);
        assert_eq!(bar_heights(LEVEL_SHOWN - 0.001, 1.0), None);
        assert_eq!(bar_heights(f32::NAN, 1.0), None);
        assert_eq!(bar_heights(-1.0, 1.0), None);
        assert_eq!(bar_heights(f32::NEG_INFINITY, 1.0), None);
        assert!(bar_heights(LEVEL_SHOWN, 1.0).is_some(), "at the threshold");
    }

    #[test]
    fn bars_stay_within_the_indicator_at_any_level_and_time() {
        let levels = [LEVEL_SHOWN, 0.1, 0.5, 0.8, 1.0, 5.0, f32::INFINITY];
        let times = [
            0.0,
            0.3,
            2.9,
            5.99,
            BAR_LOOP,
            -4.0,
            1e7,
            f32::NAN,
            f32::INFINITY,
        ];
        for level in levels {
            for time in times {
                for height in bar_heights(level, time).unwrap() {
                    assert!(
                        (MIN_BAR..=1.0).contains(&height),
                        "{level} {time}: {height}"
                    );
                }
            }
        }
        assert_eq!(bar_heights(5.0, 1.7), bar_heights(1.0, 1.7), "clamped");
    }

    #[test]
    fn at_a_normal_level_each_bar_swings_over_most_of_the_height() {
        let samples = bar_samples(0.8);
        for bar in 0..3 {
            let (low, high) = range(&samples, bar);
            assert!(high - low >= 0.5, "bar {bar}: {low}..{high}");
            assert!(low < 0.25, "bar {bar} drops low: {low}");
        }
        let (_, high) = range(&bar_samples(1.0), 1);
        assert!(high > 0.95, "full level nearly fills it: {high}");
    }

    #[test]
    fn near_silence_keeps_the_bars_low_and_still() {
        let samples = bar_samples(LEVEL_SHOWN);
        for bar in 0..3 {
            let (low, high) = range(&samples, bar);
            assert!(
                low >= MIN_BAR && high < MIN_BAR + 0.03,
                "bar {bar}: {low}..{high}"
            );
        }
    }

    #[test]
    fn louder_sound_gives_taller_bars_and_a_bigger_swing() {
        let levels = [LEVEL_SHOWN, 0.1, 0.3, 0.5, 0.7, 0.9, 1.0];
        let samples: Vec<_> = levels.iter().map(|&level| bar_samples(level)).collect();
        for pair in samples.windows(2) {
            assert!(mean(&pair[1]) > mean(&pair[0]));
            for bar in 0..3 {
                let swing = |samples: &[[f32; 3]]| {
                    let (low, high) = range(samples, bar);
                    high - low
                };
                assert!(swing(&pair[1]) > swing(&pair[0]), "bar {bar}");
            }
        }
    }

    #[test]
    fn the_three_bars_move_out_of_step() {
        let samples = bar_samples(0.8);
        let apart = samples
            .iter()
            .filter(|[a, b, c]| {
                (a - b).abs() > 0.05 && (b - c).abs() > 0.05 && (a - c).abs() > 0.05
            })
            .count();
        assert!(apart > samples.len() / 2, "{apart} of {}", samples.len());
        let peak_at = |bar: usize| {
            let (_, high) = range(&samples, bar);
            samples
                .iter()
                .position(|heights| heights[bar] == high)
                .unwrap()
        };
        assert!(peak_at(0) != peak_at(1) && peak_at(1) != peak_at(2) && peak_at(0) != peak_at(2));
    }

    #[test]
    fn bars_move_smoothly_and_repeat_after_the_loop() {
        let level = 1.0;
        // At 30 frames a second no bar jumps more than 15 % of the height between frames.
        let frame = ANIMATION_FRAME.as_secs_f32();
        for step in 0..180 {
            let time = step as f32 * frame;
            let now = bar_heights(level, time).unwrap();
            let next = bar_heights(level, time + frame).unwrap();
            for (a, b) in now.iter().zip(next) {
                assert!((a - b).abs() < 0.15, "{time}: {a} -> {b}");
            }
        }
        for time in [0.0, 0.4, 2.5] {
            let now = bar_heights(level, time).unwrap();
            let later = bar_heights(level, time + BAR_LOOP).unwrap();
            for (a, b) in now.iter().zip(later) {
                assert!((a - b).abs() < 1e-4, "{time}: {a} vs {b}");
            }
        }
    }

    #[test]
    fn bar_time_wraps_at_the_loop() {
        assert_eq!(bar_time(Duration::ZERO), 0.0);
        assert_eq!(bar_time(Duration::from_millis(1500)), 1.5);
        assert_eq!(bar_time(Duration::from_secs(6)), 0.0, "at the loop");
        assert!((bar_time(Duration::from_millis(5999)) - 5.999).abs() < 1e-6);
        let days = Duration::from_secs(40 * 86_400) + Duration::from_millis(250);
        assert!((bar_time(days) - 0.25).abs() < 1e-6, "precise after weeks");
    }

    #[test]
    fn mixer_height_for_zero_one_and_many_rows_with_and_without_notice() {
        assert_eq!(
            mixer_height(0, false),
            HEADER_HEIGHT + tokens::EMPTY_STATE_HEIGHT
        );
        assert_eq!(
            mixer_height(1, false),
            HEADER_HEIGHT + tokens::MIXER_ROW_HEIGHT
        );
        assert_eq!(
            mixer_height(3, false),
            HEADER_HEIGHT + 3.0 * tokens::MIXER_ROW_HEIGHT + 2.0 * tokens::ROW_GAP
        );
        assert_eq!(
            mixer_height(1, true) - mixer_height(1, false),
            tokens::NOTICE_HEIGHT + tokens::GAP
        );
        assert_eq!(
            mixer_height(MAX_VISIBLE_ROWS + 1, false),
            mixer_height(MAX_VISIBLE_ROWS, false),
            "capped"
        );
        assert!(mixer_height(MAX_VISIBLE_ROWS, false) > mixer_height(MAX_VISIBLE_ROWS - 1, false));
        assert_eq!(mixer_height(40, true), mixer_height(MAX_VISIBLE_ROWS, true));
    }

    #[test]
    fn the_balance_row_adds_its_height_only_while_shown() {
        assert_eq!(balance_row_space(false), 0.0);
        assert_eq!(balance_row_space(true), tokens::ICON_BUTTON + tokens::GAP);
    }

    #[test]
    fn the_balance_button_hides_without_a_balance_and_marks_off_centre() {
        assert_eq!(balance_button(None), None);
        assert_eq!(balance_button(Some(0)), Some(false));
        assert_eq!(balance_button(Some(5)), Some(true));
        assert_eq!(balance_button(Some(-5)), Some(true));
        assert_eq!(balance_button(Some(-100)), Some(true));
        assert_eq!(balance_button(Some(100)), Some(true));
    }

    #[test]
    fn an_app_balance_row_adds_one_control_and_a_row_gap() {
        assert_eq!(app_balance_row_space(false), 0.0);
        assert_eq!(
            app_balance_row_space(true),
            tokens::ICON_BUTTON + tokens::ROW_GAP
        );
        assert!(app_balance_row_space(true) < tokens::MIXER_ROW_HEIGHT + tokens::ROW_GAP);
    }

    #[test]
    fn the_row_balance_button_shows_on_hover_unless_off_centre_or_open() {
        let plain = app("A", Some("a"));
        let calm = RowBalanceButton {
            always: false,
            active: false,
        };
        assert_eq!(row_balance_button(&plain, false), Some(calm));
        assert_eq!(
            row_balance_button(&plain, true),
            Some(RowBalanceButton {
                always: true,
                active: false
            }),
            "open at the centre"
        );
        for balance in [-100, -5, 5, 100] {
            let mut off = plain.clone();
            off.balance = balance;
            let shown = RowBalanceButton {
                always: true,
                active: true,
            };
            assert_eq!(row_balance_button(&off, false), Some(shown), "{balance}");
            assert_eq!(row_balance_button(&off, true), Some(shown), "{balance}");
        }
        let mut denied = plain;
        denied.controllable = false;
        denied.balance = 30;
        assert_eq!(row_balance_button(&denied, false), None);
        assert_eq!(row_balance_button(&denied, true), None);
    }

    #[test]
    fn row_balance_tooltips_name_the_side() {
        assert_eq!(row_balance_tooltip(0), "Balance: Centre");
        assert_eq!(row_balance_tooltip(-30), "Balance: L 30");
        assert_eq!(row_balance_tooltip(100), "Balance: R 100");
    }

    #[test]
    fn an_off_centre_balance_counts_as_changed_for_the_active_order() {
        let mut app = app("A", Some("a"));
        assert_eq!(active_group(false, &app), 2);
        app.balance = -20;
        assert_eq!(active_group(false, &app), 1);
        assert_eq!(active_group(true, &app), 0, "playing still wins");
    }

    #[test]
    fn a_dragged_balance_is_whole_snapped_and_in_range() {
        assert_eq!(balance_from_slider(0.0), 0);
        assert_eq!(balance_from_slider(4.4), 0, "rounds to 4, in the snap zone");
        assert_eq!(balance_from_slider(4.6), 5, "rounds to 5, just outside");
        assert_eq!(balance_from_slider(-4.6), -5);
        assert_eq!(balance_from_slider(-3.0), 0);
        assert_eq!(balance_from_slider(-30.2), -30);
        assert_eq!(balance_from_slider(99.5), 100);
        assert_eq!(balance_from_slider(100.0), 100);
        assert_eq!(balance_from_slider(-100.0), -100);
        assert_eq!(balance_from_slider(180.0), 100);
        assert_eq!(balance_from_slider(f32::NAN), 0);
        assert_eq!(balance_from_slider(f32::NEG_INFINITY), -100);
    }
}
