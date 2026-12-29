//! The mixer section of the menu-bar popover (gpui + gpui-component): one row per app with a
//! volume slider, a mute toggle and a reset button, on two lines when the section is narrow
//! ([`logic::row_layout`] on the measured width). Every change goes through [`AudioHandle`]
//! (the same service calls the commands use), which returns at once; the new state comes back
//! through the handle's change notification.

pub mod contract;
pub mod eq_mode;
mod eq_presets;
mod eq_row;
pub mod graph;
pub mod graph_view;
pub mod logic;
mod master;
pub mod processing;
mod strips;

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::StreamExt;
use gpui::prelude::*;
use gpui::{
    Anchor, AnyView, App, Context, Entity, FocusHandle, Image, ImageFormat, KeyBinding,
    MouseButton, ObjectFit, ScrollHandle, SharedString, Subscription, Task, Window, actions,
    canvas, div, img, px, relative,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use gpui_component::slider::{Slider, SliderEvent, SliderState};
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Disableable, Selectable, Sizable, h_flex, v_flex};
use toolcrab_ui::attention::Tone;
use toolcrab_ui::clicks::{MenuOnFirstClick, OnFirstClick};
use toolcrab_ui::failure_line::{failure_height, failure_line};
use toolcrab_ui::scroll::ChainScroll as _;
use toolcrab_ui::sortable::Sortable;
use toolcrab_ui::{
    Lucide, Presentation, QuickItem, QuickShape, Section, ShowSection, balance_icon, icon_button,
    t, tokens,
};

use crate::service::{AudioApp, EqPoints, EqSetting, Level, MAX_BALANCE, Presets};
use crate::{AudioHandle, MixerLayout, SortMode};
use eq_mode::{EqMode, EqView};
use gpui::Role;
use logic::{
    ANIMATION_FRAME, AppExtra, BALANCE_ROW_HEIGHT, BUTTON_LINE_HEIGHT, DB_WIDTH, EqChip, EqShown,
    EqTarget, ExtraRow, FINE_STEP, LEVEL_REFRESH, LEVEL_SHOWN, METER_BAR_GAP, METER_BAR_WIDTH,
    METER_BARS, METER_BUTTONS_GAP, METER_HEIGHT, METER_WIDTH, MasterRows, MixerOrder, NAME_WIDTH,
    NARROW_LINE_HEIGHT, NARROW_NAME_WIDTH, PERCENT_WIDTH, PanelSubject, RowLayout, SHOWN_WITHIN,
    STEP, balance_label, bar_heights, bar_time, is_listed, meter_bars, mixer_height,
    move_selection, mute_tooltip, on_screen, percent_text, permission_refused, row_gap, row_height,
    row_key, row_layout, shows_boost, shows_reset, snap, sort_tooltip, step,
};
use toolcrab_platform::AudioSide;
use toolcrab_platform::equalizer::{BAND_HZ, BANDS, MAX_BAND_DB};

const CONTEXT: &str = "MixerSection";
/// The section's key context while it shows strips.
const STRIPS_CONTEXT: &str = "MixerSection strips";
/// The key context around an equalizer row, inside the mixer's.
const EQUALIZER_CONTEXT: &str = "MixerEqualizer";
/// The predicate of the arrow keys that act on rows.
const IN_ROWS: &str = "MixerSection && !strips";
/// The predicate of the arrow keys that act on strips.
const IN_STRIPS: &str = "MixerSection && strips";
/// Icons are fetched at twice their size for Retina screens.
const ICON_PIXELS: u32 = (tokens::APP_ICON * 2.0) as u32;
/// The size of the warning on a row or strip with a problem. In a strip it starts in the gap under
/// the name and ends in the thumb's room, 2 pt clear of the highest tick.
const PROBLEM_MARK: f32 = 12.0;
const _: () = assert!(PROBLEM_MARK - logic::STRIP_GAP + 2.0 <= logic::FADER_THUMB_ROOM - 1.0);
/// The bar under a mixer button while what the button sets changes the sound, and its gap to the
/// button.
const CHANGED_BAR_WIDTH: f32 = 14.0;
const CHANGED_BAR_HEIGHT: f32 = 2.0;
const CHANGED_BAR_GAP: f32 = 1.0;
/// The room the bar needs under a button; every row and strip has it, bar or not.
const CHANGED_BAR_ROOM: f32 = CHANGED_BAR_GAP + CHANGED_BAR_HEIGHT;
const _: () = assert!(
    CHANGED_BAR_ROOM <= logic::STRIP_PADDING
        && 2.0 * CHANGED_BAR_ROOM <= tokens::MIXER_ROW_HEIGHT - tokens::ICON_BUTTON
        && CHANGED_BAR_ROOM <= tokens::GAP
);
/// Wide enough for "Centre" and "L 100".
const BALANCE_LABEL_WIDTH: f32 = 40.0;
/// How long the mixer's sound keys rest after it took the focus from a control that left: time
/// to see that the control is gone and to stop pressing keys for it.
const FOCUS_GUARD: Duration = Duration::from_secs(1);

actions!(
    audio,
    [
        /// Select the row above.
        SelectPrevious,
        /// Select the row below.
        SelectNext,
        /// Lower the selected app's volume by 5.
        VolumeDown,
        /// Raise the selected app's volume by 5.
        VolumeUp,
        /// Lower the selected app's volume by 1.
        VolumeDownFine,
        /// Raise the selected app's volume by 1.
        VolumeUpFine,
        /// Mute or unmute the selected app.
        ToggleMute,
        /// Set the selected app back to 100 %.
        ResetVolume,
        /// Move the selected row one place up (the order becomes manual).
        MoveRowUp,
        /// Move the selected row one place down (the order becomes manual).
        MoveRowDown,
    ]
);

/// Registers the mixer's key bindings. Call once, after `gpui_component::init`.
pub fn init(cx: &mut App) {
    cx.bind_keys(
        key_bindings()
            .into_iter()
            .chain(graph_view::key_bindings())
            .chain(eq_presets::key_bindings()),
    );
}

/// The mixer's keys. Rows go up and down and their volume left and right; strips the other way.
fn key_bindings() -> Vec<KeyBinding> {
    [
        mixer_key("up", SelectPrevious, IN_ROWS),
        mixer_key("down", SelectNext, IN_ROWS),
        mixer_key("left", SelectPrevious, IN_STRIPS),
        mixer_key("right", SelectNext, IN_STRIPS),
        mixer_key("alt-shift-up", MoveRowUp, CONTEXT),
        mixer_key("alt-shift-down", MoveRowDown, CONTEXT),
        mixer_key("alt-shift-left", MoveRowUp, IN_STRIPS),
        mixer_key("alt-shift-right", MoveRowDown, IN_STRIPS),
        mixer_key("left", VolumeDown, IN_ROWS),
        mixer_key("right", VolumeUp, IN_ROWS),
        mixer_key("shift-left", VolumeDownFine, IN_ROWS),
        mixer_key("shift-right", VolumeUpFine, IN_ROWS),
        mixer_key("down", VolumeDown, IN_STRIPS),
        mixer_key("up", VolumeUp, IN_STRIPS),
        mixer_key("shift-down", VolumeDownFine, IN_STRIPS),
        mixer_key("shift-up", VolumeUpFine, IN_STRIPS),
        mixer_key("m", ToggleMute, CONTEXT),
        mixer_key("r", ResetVolume, CONTEXT),
        mixer_key("backspace", ResetVolume, CONTEXT),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// A key that acts on the selected app or selects another one where `within` holds, but not
/// inside an equalizer: there the user works on the curve, and a missed key must not change the
/// sound, move the app or put another app's equalizer under the focus.
fn mixer_key(keys: &'static str, action: impl gpui::Action, within: &str) -> [KeyBinding; 2] {
    let in_equalizer = format!("({within}) > {EQUALIZER_CONTEXT}");
    [
        KeyBinding::new(keys, action, Some(within)),
        KeyBinding::new(keys, gpui::NoAction, Some(&in_equalizer)),
    ]
}

/// The app list as a GPUI entity, refreshed whenever the service reports a change, plus the
/// app icons (fetched once per bundle id, off the main thread).
pub struct AudioModel {
    handle: AudioHandle,
    apps: Vec<AudioApp>,
    /// `None` while an icon loads or when the app has none.
    icons: HashMap<String, Option<Arc<Image>>>,
    /// `[audio] sort`, kept here by the app.
    sort: SortMode,
    /// The system output mute (`None`: the device has no mute control, or it could not be read).
    output_muted: Option<bool>,
    /// The microphone mute (`None`: the input device has no mute control, or it could not be read).
    input_muted: Option<bool>,
    /// The output balance, -100 to 100 (`None`: the device has none).
    output_balance: Option<i32>,
    /// The master equalizer, as last read from the service.
    master_equalizer: EqSetting,
    /// The user's own equalizer presets, as last read from the service.
    presets: Presets,
    /// The one extra row open in the mixer (in every view): the device balance, the master
    /// equalizer or an app's balance or equalizer.
    extra_open: Option<ExtraRow>,
    /// The equalizer rows' switches `Sliders | Points`, in every view.
    eq_views: HashMap<EqTarget, EqView>,
    /// Saves a sort mode chosen with the mixer's button (set by the app).
    on_sort_change: Option<OnSortChange>,
    /// `[audio] order`: the rows as the user put them (empty: automatic).
    manual_order: Vec<String>,
    /// Saves a new manual order (set by the app).
    on_order_change: Option<OnOrderChange>,
    /// Saves the listening choice made with the microphone row's button (set by the app).
    on_listen_change: Option<OnListenChange>,
    /// Saves the device controls opened or closed with the header's button (set by the app).
    on_controls_change: Option<OnControlsChange>,
    /// `[audio] layout`, kept here by the app; the popover shows rows whatever it says.
    layout: MixerLayout,
    /// `[audio] strip_selected`: the selected strip's key (see [`logic::shown_strip`]), in every
    /// view of the mixer.
    strip_selected: Option<String>,
    /// `[audio] strip_scroll_to_panel`: selecting a strip scrolls its panel into view.
    strip_scroll_to_panel: bool,
    /// Saves a strip selection made in the mixer (set by the app).
    on_strip_select: Option<OnStripSelect>,
    /// The last update at which an app played or had just stopped (`None`: none yet).
    played_at: Option<Instant>,
}

/// Called with the list to save after the user reordered the rows.
pub type OnOrderChange = Rc<dyn Fn(Vec<String>, &mut App)>;

/// Called with the new choice after the microphone row's listening button was clicked.
pub type OnListenChange = Rc<dyn Fn(bool, &mut App)>;

/// Called with the new state after the header's device controls button was clicked.
pub type OnControlsChange = Rc<dyn Fn(bool, &mut App)>;

/// Called with the new mode after the mixer's sort button was clicked.
pub type OnSortChange = Rc<dyn Fn(SortMode, &mut App)>;

/// Called with the new selection (`None`: none) after a strip was selected or cleared.
pub type OnStripSelect = Rc<dyn Fn(Option<String>, &mut App)>;

impl AudioModel {
    /// Creates the model and starts listening for changes. Create it once per app: the
    /// handle keeps one change listener.
    pub fn new(handle: AudioHandle, cx: &mut App) -> Entity<Self> {
        let (sender, mut changes) = futures::channel::mpsc::unbounded::<()>();
        handle.on_change(move || {
            let _ = sender.unbounded_send(());
        });
        let model = cx.new(|cx| {
            let apps = handle.apps();
            let mut model = Self {
                played_at: apps.iter().any(|app| app.playing).then(Instant::now),
                apps,
                output_muted: handle.output_muted(),
                input_muted: handle.input_muted(),
                output_balance: handle.output_balance(),
                master_equalizer: handle.master_equalizer(),
                presets: handle.presets(),
                extra_open: None,
                eq_views: HashMap::new(),
                handle,
                icons: HashMap::new(),
                sort: SortMode::default(),
                on_sort_change: None,
                manual_order: Vec::new(),
                on_order_change: None,
                on_listen_change: None,
                on_controls_change: None,
                layout: MixerLayout::default(),
                strip_selected: None,
                strip_scroll_to_panel: true,
                on_strip_select: None,
            };
            model.load_icons(cx);
            model
        });
        let weak = model.downgrade();
        cx.spawn(async move |cx| {
            while changes.next().await.is_some() {
                if weak.update(cx, |model, cx| model.refresh(cx)).is_err() {
                    return;
                }
            }
        })
        .detach();
        model
    }

    pub fn handle(&self) -> &AudioHandle {
        &self.handle
    }

    pub fn sort_mode(&self) -> SortMode {
        self.sort
    }

    /// Sets the sort mode (from the settings); the mixer re-sorts at once.
    pub fn set_sort_mode(&mut self, mode: SortMode, cx: &mut Context<Self>) {
        self.sort = mode;
        cx.notify();
    }

    /// Sets the manual row order (from the config; empty for the automatic order).
    pub fn set_manual_order(&mut self, order: Vec<String>, cx: &mut Context<Self>) {
        self.manual_order = order;
        cx.notify();
    }

    /// `save` is called with the new list after the user reordered the rows.
    pub fn set_on_order_change(&mut self, save: OnOrderChange) {
        self.on_order_change = Some(save);
    }

    /// The rows were put in `shown` order: keep it as the manual order and save it.
    fn reorder(&mut self, shown: &[String], cx: &mut Context<Self>) {
        let saved = logic::saved_order(shown, &self.manual_order);
        if saved == self.manual_order {
            return;
        }
        self.manual_order = saved.clone();
        if let Some(save) = self.on_order_change.clone() {
            save(saved, cx);
        }
        cx.notify();
    }

    /// `save` is called when the user turns listening on or off with the microphone row.
    pub fn set_on_listen_change(&mut self, save: OnListenChange) {
        self.on_listen_change = Some(save);
    }

    /// `save` is called when the user opens or closes the device controls.
    pub fn set_on_controls_change(&mut self, save: OnControlsChange) {
        self.on_controls_change = Some(save);
    }

    /// `save` is called when the user picks a mode with the mixer's button.
    pub fn set_on_sort_change(&mut self, save: OnSortChange) {
        self.on_sort_change = Some(save);
    }

    pub fn layout(&self) -> MixerLayout {
        self.layout
    }

    /// Sets the layout (from the settings); the island and the main window change at once.
    pub fn set_layout(&mut self, layout: MixerLayout, cx: &mut Context<Self>) {
        self.layout = layout;
        cx.notify();
    }

    /// The stored strip selection, shown or not (see [`logic::shown_strip`]).
    pub fn strip_selected(&self) -> Option<&str> {
        self.strip_selected.as_deref()
    }

    /// Sets the strip selection (from the config), without saving it.
    pub fn set_strip_selected(&mut self, key: Option<String>, cx: &mut Context<Self>) {
        self.strip_selected = key;
        cx.notify();
    }

    /// Sets whether selecting a strip scrolls its panel into view (from the settings).
    pub fn set_strip_scroll_to_panel(&mut self, on: bool) {
        self.strip_scroll_to_panel = on;
    }

    /// `save` is called with the new selection after the user selected or cleared a strip.
    pub fn set_on_strip_select(&mut self, save: OnStripSelect) {
        self.on_strip_select = Some(save);
    }

    /// Selects strip `key`, or clears it when it is the selected one, and saves the choice.
    fn toggle_strip(&mut self, key: &str, cx: &mut Context<Self>) {
        let selected = logic::toggle_strip(self.strip_selected.as_deref(), key);
        self.select_strip(selected, cx);
    }

    /// Selects strip `key` (`None`: none) and saves the choice.
    fn select_strip(&mut self, key: Option<String>, cx: &mut Context<Self>) {
        if self.strip_selected == key {
            return;
        }
        self.strip_selected = key.clone();
        if let Some(save) = self.on_strip_select.clone() {
            save(key, cx);
        }
        cx.notify();
    }

    /// The selected strip as shown among the strips in `order` (the app rows' keys) and the
    /// speakers' (see [`logic::shown_strip`]).
    fn shown_strip(&self, order: &[String]) -> Option<String> {
        let keys = logic::selectable_strips(self.master_rows(true).speakers, order, &self.apps);
        logic::shown_strip(self.strip_selected.as_deref(), &keys).map(str::to_string)
    }

    /// How tall the mixer wants to be now when it is `width` points wide in `presentation`.
    pub fn wanted_height(&self, width: f32, presentation: Presentation, cx: &App) -> f32 {
        match logic::shown_layout(self.layout, presentation) {
            MixerLayout::Rows => self.rows_height(width, cx),
            MixerLayout::Strips => self.strips_height(width, cx),
        }
    }

    /// The strips layout's height when it is `width` points wide.
    fn strips_height(&self, width: f32, cx: &App) -> f32 {
        let order: Vec<String> = self
            .apps
            .iter()
            .filter(|app| is_listed(app))
            .map(row_key)
            .collect();
        let target = self.shown_strip(&order).map(|key| EqTarget::of_strip(&key));
        let content = logic::panel_content_width(width);
        logic::strips_height(
            permission_refused(&self.apps),
            self.mic_notice(self.master_rows(true)),
            &logic::strip_panel(self.panel_subject(&order), self.presets.list().len()),
            width,
        ) + target.map_or(0.0, |target| self.state_space(&target, content, cx))
    }

    /// What the panel under the strips shows for the selected strip among `order` (the app
    /// rows' keys); `None` without a shown selection.
    fn panel_subject(&self, order: &[String]) -> Option<PanelSubject> {
        let key = self.shown_strip(order)?;
        if key == logic::SPEAKERS_STRIP {
            return Some(PanelSubject::Speakers {
                balance: self.output_balance.is_some(),
                equalizer: self.eq_mode(&EqTarget::Master),
                master_off: self.processing_line(&EqTarget::Master)
                    == Some(processing::Line::MasterOff),
            });
        }
        let app = self
            .apps
            .iter()
            .find(|app| is_listed(app) && row_key(app) == key)?;
        Some(logic::app_panel_subject(
            app,
            self.handle.row_slots(),
            self.eq_mode(&EqTarget::App(key)),
        ))
    }

    /// The rows layout's height when it is `width` points wide.
    fn rows_height(&self, width: f32, cx: &App) -> f32 {
        let rows = self.apps.iter().filter(|app| is_listed(app)).count();
        let layout = row_layout(width, self.handle.row_slots());
        let master = self.master_rows(false);
        let presets = self.presets.list().len();
        let equalizer = if self.master_equalizer_shown(master) {
            Some(EqTarget::Master)
        } else {
            self.app_equalizer_shown()
                .map(|app| EqTarget::App(row_key(app)))
        };
        mixer_height(rows, permission_refused(&self.apps), layout)
            + logic::master_rows_space(master)
            + logic::mic_notice_space(self.mic_notice(master))
            + logic::balance_row_space(self.balance_shown())
            + logic::app_balance_row_space(self.app_balance_shown().is_some(), layout)
            + logic::app_equalizer_row_space(self.app_equalizer_mode(), presets, layout, width)
            + logic::master_equalizer_row_space(self.master_equalizer_mode(master), presets, width)
            + equalizer.map_or(0.0, |target| self.state_space(&target, width, cx))
    }

    /// The height the line at the end of `target`'s equalizer row adds, with the gap above it,
    /// in a row `width` points wide: its problem or its state line; 0 without either or without
    /// the row ([`logic::PanelLine::MasterOff`] counts itself).
    fn state_space(&self, target: &EqTarget, width: f32, cx: &App) -> f32 {
        if self.equalizer_shown(target).is_none() {
            return 0.0;
        }
        match self.problem(target) {
            Some(text) => problem_height(&text, width, cx) + logic::ROW_PART_GAP,
            None => processing::line_space(self.processing_line(target)),
        }
    }

    /// What `target`'s equalizer row says instead of its state line while a part of the app's
    /// setting is not heard; `None` where all is well or there is no equalizer row.
    fn problem(&self, target: &EqTarget) -> Option<String> {
        self.equalizer_shown(target)?;
        let EqTarget::App(key) = target else {
            return None;
        };
        logic::problem_label(self.eq_app(key)?)
    }

    /// What says which sound passes through an equalizer now.
    fn processing(&self) -> processing::Processing {
        processing::Processing {
            offered: self.handle.equalizer_offered(),
            master_on: self.handle.master_equalizer_on(),
            master_flat: self.master_equalizer.curve().is_flat(),
            apps: processing::following(&self.apps),
        }
    }

    /// The state line of `target` ([`processing::Processing::line`]); `None` where it has none.
    fn processing_line(&self, target: &EqTarget) -> Option<processing::Line> {
        let subject = match target {
            EqTarget::Master => processing::Subject::Master,
            EqTarget::App(key) => {
                processing::Subject::App(processing::AppCurve::of(self.eq_app(key)?))
            }
        };
        self.processing().line(subject)
    }

    /// The app whose extra row is on screen, and which one: opened, listed and controllable,
    /// and for the equalizer offered here.
    fn app_extra_shown(&self) -> Option<(&AudioApp, AppExtra)> {
        let (key, extra) = self.extra_open.as_ref()?.app()?;
        if extra == AppExtra::Equalizer && !self.handle.equalizer_offered() {
            return None;
        }
        self.apps
            .iter()
            .find(|app| is_listed(app) && app.controllable && row_key(app) == key)
            .map(|app| (app, extra))
    }

    fn app_balance_shown(&self) -> Option<&AudioApp> {
        self.app_extra_shown()
            .filter(|(_, extra)| *extra == AppExtra::Balance)
            .map(|(app, _)| app)
    }

    fn app_equalizer_shown(&self) -> Option<&AudioApp> {
        self.app_extra_shown()
            .filter(|(_, extra)| *extra == AppExtra::Equalizer)
            .map(|(app, _)| app)
    }

    /// The mode of the app equalizer row on screen; `None` without one.
    fn app_equalizer_mode(&self) -> Option<EqMode> {
        let app = self.app_equalizer_shown()?;
        self.eq_mode(&EqTarget::App(row_key(app)))
    }

    /// The balance row is on screen: opened, and the device has a balance.
    fn balance_shown(&self) -> bool {
        self.extra_open == Some(ExtraRow::DeviceBalance) && self.output_balance.is_some()
    }

    /// The master equalizer's row is on screen among the master `rows`: opened, offered here and
    /// turned on, and under a speakers row that shows.
    fn master_equalizer_shown(&self, rows: MasterRows) -> bool {
        self.extra_open == Some(ExtraRow::MasterEqualizer)
            && rows.speakers
            && self.handle.master_equalizer_offered()
    }

    /// The mode of the master equalizer's row among the master `rows`; `None` without one.
    fn master_equalizer_mode(&self, rows: MasterRows) -> Option<EqMode> {
        self.master_equalizer_shown(rows)
            .then(|| self.eq_mode(&EqTarget::Master))
            .flatten()
    }

    /// `target`'s equalizer as a row shows it; `None` where none is offered, for the master
    /// while it is turned off, or for an app that is not listed or cannot be controlled.
    pub(super) fn equalizer_shown(&self, target: &EqTarget) -> Option<EqShown> {
        if !self.handle.equalizer_offered() {
            return None;
        }
        match target {
            EqTarget::Master => self
                .handle
                .master_equalizer_on()
                .then(|| EqShown::of_master(self.master_equalizer)),
            EqTarget::App(key) => self
                .apps
                .iter()
                .find(|app| is_listed(app) && app.controllable && row_key(app) == *key)
                .map(EqShown::of_app),
        }
    }

    /// Opens the extra row `clicked`, or closes it when it is the one open.
    pub(super) fn toggle_extra(&mut self, clicked: ExtraRow, cx: &mut Context<Self>) {
        self.extra_open = logic::toggle_extra(self.extra_open.take(), clicked);
        cx.notify();
    }

    /// Every app using audio, as last reported.
    pub fn apps(&self) -> &[AudioApp] {
        &self.apps
    }

    /// The last update that saw an app playing or saw the last one stop; while an app plays,
    /// [`AudioModel::apps()`] says so and this may be older.
    pub fn played_at(&self) -> Option<Instant> {
        self.played_at
    }

    /// Re-reads the state from the service. [`AudioApp::audible`] is measured, not reported, so a
    /// view that holds the meters' lease calls this on a timer to see it change.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let was_playing = self.apps.iter().any(|app| app.playing);
        self.apps = self.handle.apps();
        if was_playing || self.apps.iter().any(|app| app.playing) {
            self.played_at = Some(Instant::now());
        }
        self.output_muted = self.handle.output_muted();
        self.input_muted = self.handle.input_muted();
        self.output_balance = self.handle.output_balance();
        self.master_equalizer = self.handle.master_equalizer();
        self.presets = self.handle.presets();
        self.load_icons(cx);
        cx.notify();
    }

    fn load_icons(&mut self, cx: &mut Context<Self>) {
        for app in self.apps.iter().filter(|app| is_listed(app)) {
            let Some(bundle_id) = app.key() else {
                continue;
            };
            if self.icons.contains_key(&bundle_id) {
                continue;
            }
            self.icons.insert(bundle_id.clone(), None);
            let (pid, app_id) = (app.pid, app.app_id.clone());
            cx.spawn(async move |model, cx| {
                let png = cx
                    .background_executor()
                    .spawn(async move {
                        toolcrab_platform::app_icon_png(pid, ICON_PIXELS).or_else(|| {
                            toolcrab_platform::installed_app(app_id.as_ref()?, ICON_PIXELS)?
                                .icon_png
                        })
                    })
                    .await;
                let Some(png) = png else { return };
                let image = Arc::new(Image::from_bytes(ImageFormat::Png, png));
                let _ = model.update(cx, |model, cx| {
                    model.icons.insert(bundle_id, Some(image));
                    cx.notify();
                });
            })
            .detach();
        }
    }
}

/// The mixer's section for the popover, the island or the main window (`presentation`, which
/// decides whether it may show strips: [`logic::shown_layout`]). `model` is the app's one
/// [`AudioModel`]; `expected_width` is the section's width before it is first drawn (it is
/// measured after).
///
/// Decision record: `docs/adr/0034-audio-mixer-layout.md`.
pub fn section(
    model: Entity<AudioModel>,
    expected_width: f32,
    presentation: Presentation,
    window: &mut Window,
    cx: &mut App,
) -> Section {
    let view = cx.new(|cx| MixerSection::new(model, expected_width, presentation, window, cx));
    let height_view = view.clone();
    let focus_view = view.clone();
    Section {
        id: "audio",
        title_key: toolcrab_ui::key!("audio.section.title"),
        icon: Lucide::SlidersHorizontal.into(),
        view: AnyView::from(view),
        height: Rc::new(move |cx| height_view.read(cx).height(cx)),
        focus: Rc::new(move |window, cx| {
            let focus = focus_view.read(cx).focus.clone();
            window.focus(&focus, cx);
        }),
        preferred_width: None,
    }
}

/// A narrow row's spectrum meter (see [`MixerSection::spectrum`]).
#[derive(Default)]
struct Bands {
    target: [f32; METER_BARS],
    shown: [f32; METER_BARS],
}

struct RowSlider {
    state: Entity<SliderState>,
    /// The slider's top end, the mixer's range when it was made.
    max: u16,
    _events: Subscription,
}

/// Tells the mixer's own key presses from those meant for a control that left with the focus.
#[derive(Default)]
struct KeyGuard {
    /// The keys whose release was not heard, each with its last key-down, a repeat included.
    down: HashMap<String, Instant>,
    /// The keys pressed for the control that left; each stays blocked until its next press.
    late: HashSet<String>,
    /// Until then every press counts as late.
    until: Option<Instant>,
    /// The key that went down last is late.
    blocks: bool,
    /// The held key that has done its work; its repeats must not press what has the focus now.
    spent: Option<String>,
}

impl KeyGuard {
    /// `key` goes down or repeats; gpui does not tell which on every system.
    fn key_down(&mut self, key: &str, now: Instant) {
        let last = self.down.insert(key.to_string(), now);
        let repeats = last.is_some_and(|last| now.duration_since(last) < graph_view::REPEAT_GAP);
        if self.until.is_some_and(|until| now < until) {
            self.late.insert(key.to_string());
        } else if !repeats {
            self.late.remove(key);
        }
        self.blocks = self.late.contains(key);
        if !repeats {
            self.spent = None;
        }
    }

    /// `key`, if it is held, has done its work.
    fn spend(&mut self, key: &str) {
        self.spent = self.down.contains_key(key).then(|| key.to_string());
    }

    fn is_spent(&self, key: &str) -> bool {
        self.spent.as_deref() == Some(key)
    }

    fn key_up(&mut self, key: &str) {
        self.down.remove(key);
    }

    /// The mixer took the focus from a control that left.
    fn start(&mut self, now: Instant) {
        self.until = Some(now + FOCUS_GUARD);
        self.late.extend(self.down.keys().cloned());
    }

    /// The user turned to the mixer: every key is meant for it.
    fn end(&mut self) {
        self.until = None;
        self.late.clear();
    }
}

/// The section view, as rows or strips.
///
/// Decision record: `docs/adr/0040-launcher-double-click.md`.
pub struct MixerSection {
    model: Entity<AudioModel>,
    /// Where the section is shown; the popover never shows strips.
    presentation: Presentation,
    sliders: HashMap<String, RowSlider>,
    /// Row keys in display order (see [`MixerOrder`]).
    order: Vec<String>,
    sorter: MixerOrder,
    /// The pointer button is down on a row control; rows must not move under it.
    pressed: bool,
    /// The row whose slider is being dragged, and its level when the drag began.
    dragging: Option<(String, Level)>,
    balance_slider: Entity<SliderState>,
    /// The balance slider is held down.
    balance_dragging: bool,
    _balance_events: Subscription,
    /// The slider of the open app balance row (one row is open at a time).
    app_balance_slider: Entity<SliderState>,
    /// The row key of the app whose balance slider is held down.
    app_balance_dragging: Option<String>,
    _app_balance_events: Subscription,
    /// The band sliders of the open equalizer row, low to high.
    eq_sliders: [Entity<SliderState>; BANDS],
    /// The target of the band sliders and the band whose slider is held down.
    eq_dragging: Option<(EqTarget, usize)>,
    _eq_events: Vec<Subscription>,
    /// The graph of the open equalizer row, while that shows points.
    eq_graph: Option<eq_row::EqGraph>,
    eq_presets: eq_presets::EqPresets,
    selected: Option<String>,
    focus: FocusHandle,
    _focus_lost: Subscription,
    key_guard: KeyGuard,
    _keystrokes: Subscription,
    scroll: ScrollHandle,
    /// Scrolls the apps' strips sideways.
    strips_scroll: ScrollHandle,
    /// Scrolls the strips layout up and down: its top part (item 0) and the panel (item 1).
    page_scroll: ScrollHandle,
    /// The page's way to a newly selected strip's panel, if one is under way.
    panel_scroll: Option<strips::PanelScroll>,
    /// The app strip being dragged and the strips' sideways scroll per frame under it.
    strip_drag: Option<(String, f32)>,
    /// The section's width at the last paint; it picks the row layout.
    width: Rc<Cell<f32>>,
    /// When the section was last drawn; it is not drawn while another section is shown.
    drawn_at: Instant,
    /// The smoothed level of each metered app, read on the timer.
    levels: BTreeMap<String, f32>,
    master: master::MasterSliders,
    /// The smoothed level of each running device level, read on the timer.
    device_levels: BTreeMap<AudioSide, f32>,
    /// The spectrum of each narrow row's meter: the latest reading and the bands shown,
    /// which fall towards it between reads (empty while the rows are wide).
    spectrum: BTreeMap<String, Bands>,
    /// When the shown bands were last moved.
    spectrum_at: Instant,
    levels_read_at: Instant,
    /// The start of the level indicators' animation clock.
    epoch: Instant,
    _model: Subscription,
    /// Reads the levels, and redraws while an indicator moves, while the section is drawn;
    /// ends when it is not, the next draw starts it again.
    levels_task: Option<Task<()>>,
}

impl MixerSection {
    /// Decision record: `docs/adr/0032-audio-held-keys.md`.
    pub fn new(
        model: Entity<AudioModel>,
        expected_width: f32,
        presentation: Presentation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let balance = model.read(cx).output_balance.unwrap_or(0);
        let new_slider = |balance: i32, cx: &mut Context<Self>| {
            cx.new(|_| {
                SliderState::new()
                    .min(-(MAX_BALANCE as f32))
                    .max(MAX_BALANCE as f32)
                    .step(1.0)
                    .default_value(balance as f32)
            })
        };
        let balance_slider = new_slider(balance, cx);
        let balance_events = cx.subscribe_in(&balance_slider, window, Self::on_balance_slider);
        let app_balance_slider = new_slider(0, cx);
        let app_balance_events =
            cx.subscribe_in(&app_balance_slider, window, Self::on_app_balance_slider);
        let eq_sliders: [Entity<SliderState>; BANDS] = std::array::from_fn(|_| {
            cx.new(|_| {
                SliderState::new()
                    .min(-MAX_BAND_DB)
                    .max(MAX_BAND_DB)
                    .step(1.0)
                    .default_value(0.0)
            })
        });
        let eq_events = eq_sliders
            .iter()
            .enumerate()
            .map(|(band, slider)| {
                cx.subscribe_in(slider, window, move |this, state, event, window, cx| {
                    this.on_eq_slider(band, state, event, window, cx)
                })
            })
            .collect();
        let master = master::MasterSliders::new(window, cx);
        let section = cx.weak_entity();
        let keystrokes = cx.intercept_keystrokes(move |event, window, cx| {
            let _ = section.update(cx, |this, cx| {
                if this.focus.contains_focused(window, cx) {
                    let now = cx.background_executor().now();
                    let key = &event.keystroke.key;
                    this.key_guard.key_down(key, now);
                    if this.key_guard.is_spent(key) {
                        cx.stop_propagation();
                    }
                }
            });
        });
        Self {
            presentation,
            eq_sliders,
            eq_dragging: None,
            _eq_events: eq_events,
            eq_graph: None,
            eq_presets: eq_presets::EqPresets::new(window, cx),
            master,
            device_levels: BTreeMap::new(),
            balance_slider,
            balance_dragging: false,
            _balance_events: balance_events,
            app_balance_slider,
            app_balance_dragging: None,
            _app_balance_events: app_balance_events,
            sliders: HashMap::new(),
            order: Vec::new(),
            sorter: MixerOrder::default(),
            pressed: false,
            dragging: None,
            selected: None,
            focus: cx.focus_handle(),
            _focus_lost: cx.on_focus_lost(window, Self::keep_focus),
            key_guard: KeyGuard::default(),
            _keystrokes: keystrokes,
            scroll: ScrollHandle::new(),
            strips_scroll: ScrollHandle::new(),
            page_scroll: ScrollHandle::new(),
            panel_scroll: None,
            strip_drag: None,
            width: Rc::new(Cell::new(expected_width)),
            // Not drawn yet: a section created behind another tab must not count as shown.
            drawn_at: Instant::now()
                .checked_sub(SHOWN_WITHIN)
                .unwrap_or_else(Instant::now),
            levels: BTreeMap::new(),
            spectrum: BTreeMap::new(),
            spectrum_at: Instant::now(),
            levels_read_at: Instant::now(),
            epoch: Instant::now(),
            _model: cx.observe(&model, |_, _, cx| cx.notify()),
            model,
            levels_task: None,
        }
    }

    /// Levels are measured, not reported, so they are read on a timer, only while shown.
    fn read_levels_while_shown(&mut self, cx: &mut Context<Self>) {
        if self.levels_task.is_some() {
            return;
        }
        self.levels_task = Some(cx.spawn(async move |this, cx| {
            let mut wait = LEVEL_REFRESH;
            loop {
                cx.background_executor().timer(wait).await;
                let next = this.update(cx, |this, cx| {
                    if !on_screen(this.drawn_at.elapsed()) {
                        this.levels_task = None;
                        return None;
                    }
                    // Half a frame early, so a 30 Hz tick does not skip a level read.
                    if this.levels_read_at.elapsed() + ANIMATION_FRAME / 2 >= LEVEL_REFRESH {
                        this.read_levels(cx);
                    } else {
                        cx.notify();
                    }
                    let animating = this
                        .levels
                        .values()
                        .chain(this.device_levels.values())
                        .any(|&level| level >= LEVEL_SHOWN)
                        || this
                            .spectrum
                            .values()
                            .any(|bands| bands.shown.iter().any(|&band| band > 0.0));
                    Some(if animating {
                        ANIMATION_FRAME
                    } else {
                        LEVEL_REFRESH
                    })
                });
                match next {
                    Ok(Some(next)) => wait = next,
                    _ => return,
                }
            }
        }));
    }

    /// Reads the levels, the spectra while the rows are narrow (only then do the taps keep
    /// samples), and the app list (for [`AudioApp::audible`]).
    fn read_levels(&mut self, cx: &mut Context<Self>) {
        let handle = self.model.read(cx).handle.clone();
        handle.refresh_players();
        self.levels = handle.levels();
        self.device_levels = handle.device_levels();
        if !self.strips(cx) && row_layout(self.width.get(), handle.row_slots()) == RowLayout::Narrow
        {
            let spectra = handle.spectra();
            self.spectrum.retain(|key, _| self.order.contains(key));
            for key in &self.order {
                self.spectrum.entry(key.clone()).or_default().target =
                    spectra.get(key).copied().unwrap_or_default();
            }
        } else {
            self.spectrum.clear();
        }
        self.levels_read_at = Instant::now();
        self.model.update(cx, |model, cx| model.refresh(cx));
        cx.notify();
    }

    pub fn height(&self, cx: &App) -> f32 {
        self.model
            .read(cx)
            .wanted_height(self.width.get(), self.presentation, cx)
    }

    /// The section shows strips: chosen, and not in the popover.
    fn strips(&self, cx: &App) -> bool {
        logic::shown_layout(self.model.read(cx).layout, self.presentation) == MixerLayout::Strips
    }

    /// The key the keys act on: the selected strip in strips, else the selected row.
    fn key_target(&self, cx: &App) -> Option<String> {
        if self.strips(cx) {
            self.model.read(cx).shown_strip(&self.order)
        } else {
            self.selected.clone()
        }
    }

    fn app(&self, key: &str, cx: &App) -> Option<AudioApp> {
        self.model
            .read(cx)
            .apps
            .iter()
            .find(|app| row_key(app) == key)
            .cloned()
    }

    fn selected_app(&self, cx: &App) -> Option<AudioApp> {
        let app = self.app(&self.key_target(cx)?, cx)?;
        app.controllable.then_some(app)
    }

    /// The speakers' strip is the one the keys act on.
    fn speakers_targeted(&self, cx: &App) -> bool {
        self.key_target(cx).as_deref() == Some(logic::SPEAKERS_STRIP)
    }

    /// Runs `change` with the app's id text (nothing without one), reports a refusal, and reads the new state at
    /// once so the next frame does not draw the old value.
    fn change(
        &mut self,
        app: &AudioApp,
        change: impl FnOnce(&AudioHandle, &str) -> Result<(), String>,
        cx: &mut Context<Self>,
    ) {
        let Some(app_id) = app.key() else {
            return;
        };
        let handle = self.model.read(cx).handle.clone();
        if let Err(error) = change(&handle, &app_id) {
            log::error!("{error}");
        }
        self.model.update(cx, |model, cx| model.refresh(cx));
    }

    fn set_volume(&mut self, app: &AudioApp, volume: u16, cx: &mut Context<Self>) {
        self.change(
            app,
            |handle, id| handle.set_volume(id, i64::from(volume)),
            cx,
        );
    }

    fn drag_volume(&mut self, app: &AudioApp, volume: u16, cx: &mut Context<Self>) {
        let start = self.dragging.as_ref().map(|(_, start)| *start);
        self.change(
            app,
            |handle, id| handle.drag_volume(id, i64::from(volume), start),
            cx,
        );
    }

    fn toggle_mute(&mut self, app: &AudioApp, cx: &mut Context<Self>) {
        let muted = !app.muted;
        self.change(app, |handle, id| handle.set_muted(id, muted), cx);
    }

    fn toggle_playback(&mut self, app: &AudioApp, cx: &mut Context<Self>) {
        let Some(playback) = &app.playback else {
            return;
        };
        if let Err(error) = self.model.read(cx).handle.toggle_playback(playback) {
            log::error!("{error}");
        }
    }

    /// Back to 100 % and unmuted; the balance has its own reset.
    fn reset(&mut self, app: &AudioApp, cx: &mut Context<Self>) {
        self.change(app, |handle, id| handle.reset_volume(id), cx);
    }

    fn on_slider(
        &mut self,
        key: &str,
        state: &Entity<SliderState>,
        event: &SliderEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            SliderEvent::Change(value) => {
                let volume = snap(value.end());
                let app = self.app(key, cx);
                let handle = self.model.read(cx).handle.clone();
                self.dragging = logic::drag_after_change(
                    self.dragging.take(),
                    key.to_string(),
                    drags(self.pressed, window),
                    || handle.volume_level(key),
                );
                self.selected = Some(key.to_string());
                if value.end() != f32::from(volume) {
                    state.update(cx, |state, cx| {
                        state.set_value(f32::from(volume), window, cx)
                    });
                }
                if let Some(app) = app {
                    self.drag_volume(&app, volume, cx);
                }
            }
            SliderEvent::Release(_) => {
                self.dragging = None;
                cx.notify();
            }
        }
    }

    fn on_balance_slider(
        &mut self,
        state: &Entity<SliderState>,
        event: &SliderEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            SliderEvent::Change(value) => {
                let balance = logic::balance_from_slider(value.end());
                self.balance_dragging = true;
                if value.end() != balance as f32 {
                    state.update(cx, |state, cx| state.set_value(balance as f32, window, cx));
                }
                self.set_balance(balance, cx);
            }
            SliderEvent::Release(_) => {
                self.balance_dragging = false;
                cx.notify();
            }
        }
    }

    fn set_balance(&mut self, balance: i32, cx: &mut Context<Self>) {
        let handle = self.model.read(cx).handle.clone();
        if let Err(error) = handle.set_output_balance(balance) {
            log::error!("{error}");
        }
        self.model.update(cx, |model, cx| model.refresh(cx));
    }

    /// Moves the balance sliders to the device's and the open app's balance, unless the
    /// pointer holds them.
    fn sync_balance_sliders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let balance_app = self.balance_app(cx);
        let open = balance_app.as_ref().map(row_key);
        let model = self.model.read(cx);
        if !logic::still_held(
            self.app_balance_dragging.as_ref(),
            drags(self.pressed, window),
            open.as_ref(),
        ) {
            self.app_balance_dragging = None;
        }
        let wanted = [
            (
                &self.balance_slider,
                self.balance_dragging,
                model.output_balance,
            ),
            (
                &self.app_balance_slider,
                self.app_balance_dragging.is_some(),
                balance_app.map(|app| app.balance),
            ),
        ]
        .map(|(slider, dragging, balance)| (slider.clone(), dragging, balance));
        for (slider, dragging, balance) in wanted {
            if let Some(balance) = balance
                && !dragging
                && slider.read(cx).value().end() != balance as f32
            {
                slider.update(cx, |state, cx| state.set_value(balance as f32, window, cx));
            }
        }
    }

    fn on_app_balance_slider(
        &mut self,
        state: &Entity<SliderState>,
        event: &SliderEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            SliderEvent::Change(value) => {
                let balance = logic::balance_from_slider(value.end());
                self.app_balance_dragging = logic::hold_after_change(
                    self.balance_app(cx).as_ref().map(row_key),
                    drags(self.pressed, window),
                );
                if value.end() != balance as f32 {
                    state.update(cx, |state, cx| state.set_value(balance as f32, window, cx));
                }
                self.set_app_balance(balance, cx);
            }
            SliderEvent::Release(_) => {
                self.app_balance_dragging = None;
                cx.notify();
            }
        }
    }

    /// The app whose balance slider is on screen: the selected strip's in strips, else the one
    /// whose balance row is open.
    fn balance_app(&self, cx: &App) -> Option<AudioApp> {
        let model = self.model.read(cx);
        if !self.strips(cx) {
            return model.app_balance_shown().cloned();
        }
        let key = model.shown_strip(&self.order)?;
        model
            .apps
            .iter()
            .find(|app| is_listed(app) && row_key(app) == key)
            .filter(|app| logic::row_balance_button(app, false).is_some())
            .cloned()
    }

    /// Sets the balance of the app whose balance slider is on screen.
    fn set_app_balance(&mut self, balance: i32, cx: &mut Context<Self>) {
        let Some(app) = self.balance_app(cx) else {
            return;
        };
        self.change(
            &app,
            |handle, id| handle.set_balance(id, i64::from(balance)),
            cx,
        );
    }

    /// The target the band sliders belong to and show: the selected strip's in strips, else the
    /// open equalizer row's.
    fn eq_target(&self, cx: &App) -> Option<EqTarget> {
        let model = self.model.read(cx);
        let strips = self.strips(cx);
        let shown = if strips {
            model.shown_strip(&self.order)
        } else {
            None
        };
        match logic::eq_target(strips, shown.as_deref(), model.extra_open.as_ref())? {
            target if strips => model.equalizer_shown(&target).map(|_| target),
            EqTarget::Master => model
                .master_equalizer_shown(model.master_rows(false))
                .then_some(EqTarget::Master),
            EqTarget::App(_) => model
                .app_equalizer_shown()
                .map(|app| EqTarget::App(row_key(app))),
        }
    }

    fn on_eq_slider(
        &mut self,
        band: usize,
        state: &Entity<SliderState>,
        event: &SliderEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            SliderEvent::Change(value) => {
                let db = logic::band_from_slider(value.end());
                let target = self.eq_target(cx);
                self.eq_dragging =
                    logic::hold_after_change(target.clone(), drags(self.pressed, window))
                        .map(|target| (target, band));
                if value.end() != f32::from(db) {
                    state.update(cx, |state, cx| state.set_value(f32::from(db), window, cx));
                }
                if let Some(target) = target {
                    self.change_equalizer(&target, EqChange::Band(band, db), cx);
                }
            }
            SliderEvent::Release(_) => {
                self.eq_dragging = None;
                cx.notify();
            }
        }
    }

    /// Moves the band sliders to the curve of their target ([`Self::eq_target`]), except the
    /// one held down.
    fn sync_eq_sliders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.eq_target(cx);
        if !logic::still_held(
            self.eq_dragging.as_ref().map(|(target, _)| target),
            drags(self.pressed, window),
            target.as_ref(),
        ) {
            self.eq_dragging = None;
        }
        let Some(shown) = target.and_then(|target| self.model.read(cx).equalizer_shown(&target))
        else {
            return;
        };
        let held = self.eq_dragging.as_ref().map(|(_, band)| *band);
        let values = logic::band_slider_values(shown.bands, held);
        for (slider, value) in self.eq_sliders.clone().iter().zip(values) {
            if let Some(db) = value
                && slider.read(cx).value().end() != f32::from(db)
            {
                slider.update(cx, |state, cx| state.set_value(f32::from(db), window, cx));
            }
        }
    }

    /// Changes `target`'s equalizer: a chip picked, one band moved (a following app turns to
    /// its own "Custom"), "Reset" (its custom curve to 0 dB), or its own points set.
    pub(super) fn change_equalizer(
        &mut self,
        target: &EqTarget,
        change: EqChange,
        cx: &mut Context<Self>,
    ) {
        if !matches!(change, EqChange::Points(_)) {
            self.forget_sent_points();
        }
        if !matches!(change, EqChange::Pick(_)) {
            self.model
                .update(cx, |model, _| model.note_eq_origin(target));
        }
        let handle = self.model.read(cx).handle.clone();
        let result = match target {
            EqTarget::Master => match change {
                EqChange::Pick(EqChip::Choice(choice)) => handle.set_master_equalizer(choice),
                EqChange::Pick(EqChip::Default) => return,
                EqChange::Band(band, db) => handle.set_master_equalizer_band(band, i64::from(db)),
                EqChange::Reset => handle.set_master_equalizer_bands(&[0; BANDS]),
                EqChange::Points(points) => handle.set_master_equalizer_points(points),
            },
            EqTarget::App(key) => {
                let model = self.model.read(cx);
                let Some(id) = model
                    .apps
                    .iter()
                    .find(|app| row_key(app) == *key)
                    .and_then(AudioApp::key)
                else {
                    return;
                };
                match change {
                    EqChange::Pick(EqChip::Choice(choice)) => handle.set_equalizer(&id, choice),
                    EqChange::Pick(EqChip::Default) => handle.follow_master_equalizer(&id),
                    EqChange::Band(band, db) => handle.set_equalizer_band(&id, band, i64::from(db)),
                    EqChange::Reset => handle.set_equalizer_bands(&id, &[0; BANDS]),
                    EqChange::Points(points) => handle.set_equalizer_points(&id, points),
                }
            }
        };
        if let Err(error) = result {
            log::error!("{error}");
            self.forget_sent_points();
        }
        self.model.update(cx, |model, cx| model.refresh(cx));
    }

    /// [`Self::equalizer_block`] as the page shows it. In the panel of a strip it is in an area as
    /// high as itself, one for each strip: a failure line that stands in a panel just opened does
    /// not move the page.
    ///
    /// Decision record: `docs/adr/0140-failures-say-why-in-the-apps-language.md`.
    pub(super) fn render_equalizer(
        &self,
        target: &EqTarget,
        width: f32,
        cx: &Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let block = self.equalizer_block(target, width, cx)?;
        if !self.strips(cx) {
            return Some(block.into_any_element());
        }
        let area = div()
            .id(SharedString::from(format!("{}-area", equalizer_id(target))))
            .flex_none()
            .w_full()
            .overflow_y_revealing()
            .child(block);
        Some(area.into_any_element())
    }

    /// The equalizer block of `target` (its switch, its chips, "Reset" and the
    /// band sliders or the graph, see [`equalizer_row`], then its state line) for a mixer `width`
    /// points wide; `None` where it has none.
    fn equalizer_block(
        &self,
        target: &EqTarget,
        width: f32,
        cx: &Context<Self>,
    ) -> Option<gpui::Stateful<gpui::Div>> {
        let model = self.model.read(cx);
        let (shown, mode) = (model.equalizer_shown(target)?, model.eq_mode(target)?);
        let graph = self.eq_graph.as_ref().filter(|_| mode == EqMode::Points);
        let body = graph.map_or_else(
            || band_sliders(&self.eq_sliders, cx).into_any_element(),
            |graph| graph.view.clone().into_any_element(),
        );
        let (pick, reset) = (cx.entity(), cx.entity());
        let (pick_target, reset_target) = (target.clone(), target.clone());
        Some(tracking_press(
            equalizer_row(
                (equalizer_id(target), model.equalizer_name(target)?),
                (&shown, mode, &model.presets),
                (
                    self.render_eq_switch(target, mode, cx),
                    self.render_preset_cells(target, &shown, cx),
                ),
                body,
                width,
                move |chip, cx| {
                    pick.update(cx, |this, cx| this.pick_eq_chip(&pick_target, chip, cx))
                },
                move |window, cx| {
                    reset.update(cx, |this, cx| {
                        this.reset_equalizer(&reset_target, window, cx)
                    })
                },
            )
            // Last, so the chips and the sliders stay in place when it comes and goes.
            .children(match model.problem(target) {
                Some(text) => Some(render_problem(text, cx).into_any_element()),
                None => model
                    .processing_line(target)
                    .map(|line| self.render_processing_line(line, cx).into_any_element()),
            }),
            cx,
        ))
    }

    /// A state line, [`processing::LINE_HEIGHT`] high, with an info mark or the button to the
    /// master or to its setting where `line` has one.
    fn render_processing_line(&self, line: processing::Line, cx: &Context<Self>) -> gpui::Div {
        use processing::Line;
        let theme = cx.theme();
        let section = cx.entity();
        let button = |id: &'static str, label: String| {
            Button::new(id)
                .debug_selector(move || id.into())
                .label(label)
                .outline()
                .xsmall()
                .flex_none()
        };
        let open = match line {
            Line::FollowsMaster => Some(
                button("eq-open-master", t!("audio.processing.open_master")).on_first_click(
                    move |_, _, cx| {
                        section.update(cx, |this, cx| this.open_master(cx));
                    },
                ),
            ),
            Line::MasterOff => Some(
                button("eq-open-settings", t!("audio.processing.open_settings")).on_first_click(
                    |_, _, cx| {
                        // The click may come from the main window, which is about to change page.
                        cx.defer(|cx| toolcrab_ui::host::show_settings(contract::ID, cx));
                    },
                ),
            ),
            _ => None,
        };
        let info = line.info().map(|tip| {
            let tip = SharedString::from(tip);
            div()
                .id("eq-processing-info")
                .role(Role::Image)
                .aria_label(tip.clone())
                .flex_none()
                .child(
                    gpui_component::Icon::from(Lucide::Info)
                        .small()
                        .text_color(theme.info),
                )
                .tooltip(move |window, cx| {
                    Tooltip::new(toolcrab_ui::tooltip::text(tip.clone())).build(window, cx)
                })
        });
        h_flex()
            .debug_selector(|| "eq-processing-line".into())
            .h(px(processing::LINE_HEIGHT))
            .flex_none()
            .gap_1()
            .items_center()
            .text_size(px(tokens::TEXT_SMALL))
            .line_height(px(processing::LINE_TEXT_HEIGHT))
            .text_color(if line == Line::MasterFlat {
                theme.muted_foreground
            } else {
                theme.foreground
            })
            .children(info)
            .child(processing_note(line))
            .children(open)
    }

    /// The focused control left the window. The mixer takes the focus when the control was inside
    /// it, or its keys would do nothing until the next Tab or click. Keys still meant for the
    /// control change no sound and no order ([`KeyGuard`]). The open list of the user's presets
    /// keeps the focus of its own controls.
    fn keep_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(around) = window
            .focus_lost_restore_target(cx)
            .filter(|around| self.focus.contains(around, window))
        else {
            return;
        };
        if self.eq_presets.keep_in_list(&around, window, cx) {
            return;
        }
        window.focus(&self.focus, cx);
        self.key_guard.start(cx.background_executor().now());
    }

    /// Shows the master equalizer: the speakers' strip selected, or its row open under the
    /// speakers row (with the device controls).
    fn open_master(&mut self, cx: &mut Context<Self>) {
        if self.strips(cx) {
            self.change_strip(logic::StripChange::Toggle(logic::SPEAKERS_STRIP.into()), cx);
            return;
        }
        self.model.update(cx, |model, cx| {
            if !model.handle.device_controls_open() {
                model.set_device_controls_open(true, cx);
            }
            model.extra_open = Some(ExtraRow::MasterEqualizer);
            cx.notify();
        });
    }

    /// The sound of `subject` passes through an equalizer now.
    fn processed(&self, subject: processing::Subject, cx: &App) -> bool {
        self.model.read(cx).processing().marks(subject)
    }

    /// [`Self::processed`] for `app`; not while its row or strip shows [`Self::problem_mark`].
    fn app_processed(&self, app: &AudioApp, cx: &App) -> bool {
        let curve = processing::AppCurve::of(app);
        logic::problem_label(app).is_none() && self.processed(processing::Subject::App(curve), cx)
    }

    /// The warning at `app`'s row or strip while a part of its setting is not heard.
    fn problem_mark(
        &self,
        key: &str,
        app: &AudioApp,
        cx: &Context<Self>,
    ) -> Option<gpui::Stateful<gpui::Div>> {
        let problem = logic::problem_label(app)?;
        use toolcrab_ui::attention;
        let id = format!("problem-{key}");
        let problem = SharedString::from(problem);
        Some(
            div()
                .debug_selector(|| id.clone())
                .id(SharedString::from(id))
                .role(Role::Image)
                .aria_label(problem.clone())
                .flex_none()
                .child(
                    gpui_component::Icon::from(attention::icon(Tone::Warning))
                        .size(px(PROBLEM_MARK))
                        .text_color(attention::colour(Tone::Warning, cx)),
                )
                .tooltip(move |window, cx| {
                    Tooltip::new(toolcrab_ui::tooltip::text(problem.clone())).build(window, cx)
                }),
        )
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.strips(cx) {
            self.change_strip(logic::StripChange::Step(delta), cx);
            return;
        }
        self.selected = move_selection(&self.order, self.selected.as_deref(), delta);
        let model = self.model.read(cx);
        let extra_open = model.app_extra_shown().map(|(app, _)| row_key(app));
        if let Some(index) = self
            .selected
            .as_deref()
            .and_then(|key| logic::list_index(&self.order, key, extra_open.as_deref()))
        {
            self.scroll.scroll_to_item(index);
        }
        cx.notify();
    }

    fn step_selected(&mut self, delta: i32, cx: &mut Context<Self>) {
        if self.key_guard.blocks {
            return;
        }
        if self.speakers_targeted(cx) {
            self.step_speakers(delta, cx);
        } else if let Some(app) = self.selected_app(cx) {
            let max = self.model.read(cx).handle.max_volume();
            self.set_volume(&app, step(app.volume, delta, max), cx);
        }
    }

    fn select_previous(&mut self, _: &SelectPrevious, _: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(-1, cx);
    }

    fn select_next(&mut self, _: &SelectNext, _: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(1, cx);
    }

    fn volume_down(&mut self, _: &VolumeDown, _: &mut Window, cx: &mut Context<Self>) {
        self.step_selected(-STEP, cx);
    }

    fn volume_up(&mut self, _: &VolumeUp, _: &mut Window, cx: &mut Context<Self>) {
        self.step_selected(STEP, cx);
    }

    fn volume_down_fine(&mut self, _: &VolumeDownFine, _: &mut Window, cx: &mut Context<Self>) {
        self.step_selected(-FINE_STEP, cx);
    }

    fn volume_up_fine(&mut self, _: &VolumeUpFine, _: &mut Window, cx: &mut Context<Self>) {
        self.step_selected(FINE_STEP, cx);
    }

    fn toggle_mute_selected(&mut self, _: &ToggleMute, _: &mut Window, cx: &mut Context<Self>) {
        if self.key_guard.blocks {
            return;
        }
        if self.speakers_targeted(cx) {
            master::toggle_device_mute(&self.model, AudioSide::Output, cx);
        } else if let Some(app) = self.selected_app(cx) {
            self.toggle_mute(&app, cx);
        }
    }

    fn move_row_up(&mut self, _: &MoveRowUp, _: &mut Window, cx: &mut Context<Self>) {
        self.move_row(-1, cx);
    }

    fn move_row_down(&mut self, _: &MoveRowDown, _: &mut Window, cx: &mut Context<Self>) {
        self.move_row(1, cx);
    }

    /// Moves the selected row or strip `delta` places along the order.
    fn move_row(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.key_guard.blocks {
            return;
        }
        if self.strips(cx) {
            self.change_strip(logic::StripChange::Move(delta), cx);
        } else {
            self.move_selected_row(delta, cx);
        }
    }

    fn move_selected_row(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(key) = self.key_target(cx) else {
            return;
        };
        if let Some(order) = toolcrab_ui::sortable::move_by(&self.order, &key, delta) {
            self.model.update(cx, |model, cx| model.reorder(&order, cx));
        }
    }

    /// The mixer's order as a [`Sortable`] list `group` laid along `axis`; a drop or a key that
    /// moves an app saves the new order as the manual one.
    fn sortable(&self, group: &'static str, axis: gpui::Axis) -> Sortable {
        let model = self.model.clone();
        Sortable::new(
            group,
            self.order
                .iter()
                .map(|key| SharedString::from(key.clone()))
                .collect(),
            axis,
            Rc::new(move |order, _, cx| {
                let order: Vec<String> = order.iter().map(|key| key.to_string()).collect();
                model.update(cx, |model, cx| model.reorder(&order, cx));
            }),
        )
    }

    fn reset_selected(&mut self, _: &ResetVolume, _: &mut Window, cx: &mut Context<Self>) {
        if self.key_guard.blocks {
            return;
        }
        if let Some(app) = self.selected_app(cx) {
            self.reset(&app, cx);
        }
    }

    /// Creates a slider for each new row, drops those of gone rows (and every one when the
    /// range changed), and moves each slider to its app's volume, except the one being
    /// dragged (the pointer owns it).
    fn sync_sliders(&mut self, apps: &[AudioApp], window: &mut Window, cx: &mut Context<Self>) {
        let max = self.model.read(cx).handle.max_volume();
        self.sliders
            .retain(|key, slider| self.order.contains(key) && slider.max == max);
        for app in apps.iter().filter(|app| is_listed(app)) {
            let key = row_key(app);
            let volume = f32::from(app.volume);
            if let Some(slider) = self.sliders.get(&key) {
                if self.dragging.as_ref().map(|(row, _)| row) != Some(&key)
                    && slider.state.read(cx).value().end() != volume
                {
                    slider
                        .state
                        .update(cx, |state, cx| state.set_value(volume, window, cx));
                }
                continue;
            }
            let state = cx.new(|_| {
                SliderState::new()
                    .min(0.0)
                    .max(f32::from(max))
                    .step(1.0)
                    .default_value(volume)
            });
            let event_key = key.clone();
            let events = cx.subscribe_in(&state, window, move |this, state, event, window, cx| {
                this.on_slider(&event_key, state, event, window, cx);
            });
            self.sliders.insert(
                key,
                RowSlider {
                    state,
                    max,
                    _events: events,
                },
            );
        }
    }
}

impl Render for MixerSection {
    /// Decision record: `docs/adr/0031-audio-gpui-workarounds.md`.
    /// Decision record: `docs/adr/0036-audio-shown-state.md`.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !on_screen(self.drawn_at.elapsed()) {
            self.model.read(cx).handle.refresh_balance();
            // Reads stopped while hidden; old bands would show a stale past.
            self.spectrum.clear();
        }
        self.drawn_at = Instant::now();
        let elapsed = self.spectrum_at.elapsed();
        self.spectrum_at = Instant::now();
        for bands in self.spectrum.values_mut() {
            bands.shown = logic::smooth_bands(&bands.shown, &bands.target, elapsed);
        }
        self.read_levels_while_shown(cx);
        let handle = self.model.read(cx).handle.clone();
        if self.strips(cx) {
            handle.keep_strips();
        } else {
            handle.keep_panel();
        }
        let apps = self.model.read(cx).apps.clone();
        let audible: BTreeSet<String> = apps
            .iter()
            .map(row_key)
            .filter(|key| {
                let level = self.levels.get(key).copied().unwrap_or(0.0);
                level >= LEVEL_SHOWN
                    || apps
                        .iter()
                        .any(|app| row_key(app) == *key && app.audible == Some(true))
            })
            .collect();
        let mode = self.model.read(cx).sort;
        let held = self.dragging.is_some() || self.pressed;
        let automatic = self
            .sorter
            .update(mode, &apps, &audible, Instant::now(), held)
            .to_vec();
        self.order = logic::with_manual_order(&self.model.read(cx).manual_order, &automatic);
        self.sync_sliders(&apps, window, cx);
        self.sync_balance_sliders(window, cx);
        self.sync_eq_sliders(window, cx);
        self.sync_eq_graph(window, cx);
        self.sync_eq_presets(window, cx);
        self.sync_master_sliders(window, cx);
        let strips = self.strips(cx);
        if strips {
            self.step_strip_scrolls(window, cx);
        }
        let device_balance = (!strips && self.model.read(cx).balance_shown()).then(|| {
            let balance = self.model.read(cx).output_balance.unwrap_or(0);
            let entity = cx.entity();
            let row = balance_row(
                "mixer-balance",
                logic::device_balance_name(),
                &self.balance_slider,
                balance,
                move |cx| entity.update(cx, |this, cx| this.set_balance(0, cx)),
                cx,
            );
            owner_group(row, t!("audio.master.speakers"))
        });
        let app_extra = self
            .model
            .read(cx)
            .app_extra_shown()
            .map(|(app, extra)| (row_key(app), extra));
        let width = self.width.clone();
        let measure = canvas(
            move |bounds, window, _| {
                let measured = f32::from(bounds.size.width);
                if (measured - width.get()).abs() > 0.5 {
                    width.set(measured);
                    window.request_animation_frame();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        let slots = self.model.read(cx).handle.row_slots();
        let layout = row_layout(self.width.get(), slots);
        let master_rows = self.model.read(cx).master_rows(strips);
        let shown_master_rows = if strips {
            master_rows.above_strips()
        } else {
            master_rows
        };
        let device_extra = device_balance
            .map(IntoElement::into_any_element)
            .or_else(|| {
                self.model
                    .read(cx)
                    .master_equalizer_shown(shown_master_rows)
                    .then(|| self.render_equalizer(&EqTarget::Master, self.width.get(), cx))
                    .flatten()
                    .map(IntoElement::into_any_element)
            });
        let master = self.render_master(shown_master_rows, layout, device_extra, cx);
        let notice = permission_refused(&apps)
            .then(|| render_notice(audio_capture_notice(self.model.read(cx).handle.clone()), cx));
        let ducked = self
            .model
            .read(cx)
            .handle
            .ducked()
            .then(|| render_ducked(cx));
        let strip_panel = strips.then(|| self.render_strip_panel(&apps, cx)).flatten();
        let body = if strips {
            self.render_strips(&apps, master_rows, cx)
        } else if self.order.is_empty() {
            empty_state(cx)
                .h(px(tokens::EMPTY_STATE_HEIGHT))
                .into_any_element()
        } else {
            let rows_order = self.sortable("mixer-rows", gpui::Axis::Vertical);
            let rows: Vec<_> = self
                .order
                .iter()
                .filter_map(|key| apps.iter().find(|app| row_key(app) == *key))
                .flat_map(|app| {
                    let open = app_extra
                        .as_ref()
                        .filter(|(key, _)| *key == row_key(app))
                        .map(|(_, extra)| *extra);
                    let row = self
                        .render_row(app, open, layout, &rows_order, cx)
                        .into_any_element();
                    let entity = cx.entity();
                    let extra = open.and_then(|extra| match extra {
                        AppExtra::Balance => Some(
                            tracking_press(
                                owner_group(
                                    balance_row(
                                        "app-balance",
                                        logic::app_balance_name(app),
                                        &self.app_balance_slider,
                                        app.balance,
                                        move |cx| {
                                            entity
                                                .update(cx, |this, cx| this.set_app_balance(0, cx))
                                        },
                                        cx,
                                    ),
                                    logic::spoken_name(app),
                                ),
                                cx,
                            )
                            .into_any_element(),
                        ),
                        AppExtra::Equalizer => self
                            .render_equalizer(&EqTarget::App(row_key(app)), self.width.get(), cx)
                            .map(IntoElement::into_any_element),
                    });
                    std::iter::once(row).chain(extra)
                })
                .collect();
            div()
                .id("mixer-rows")
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .gap(px(row_gap(layout)))
                .overflow_y_chained()
                .track_scroll(&self.scroll)
                .children(rows)
                .into_any_element()
        };

        let content: Vec<gpui::AnyElement> =
            std::iter::once(self.render_header(cx).into_any_element())
                .chain(master)
                .chain((!strips).then(|| self.render_divider(cx).into_any_element()))
                .chain(notice.map(IntoElement::into_any_element))
                .chain(ducked.map(IntoElement::into_any_element))
                .chain([body])
                .collect();
        let root = v_flex()
            .key_context(if strips { STRIPS_CONTEXT } else { CONTEXT })
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::select_previous))
            .on_action(cx.listener(Self::select_next))
            .on_action(cx.listener(Self::volume_down))
            .on_action(cx.listener(Self::volume_up))
            .on_action(cx.listener(Self::volume_down_fine))
            .on_action(cx.listener(Self::volume_up_fine))
            .on_action(cx.listener(Self::toggle_mute_selected))
            .on_action(cx.listener(Self::reset_selected))
            .on_action(cx.listener(Self::move_row_up))
            .on_action(cx.listener(Self::move_row_down))
            .capture_key_down(cx.listener(Self::cancel_strip_drag))
            .capture_key_up(cx.listener(|this, event: &gpui::KeyUpEvent, _, _| {
                this.key_guard.key_up(&event.keystroke.key);
            }))
            .capture_any_mouse_down(cx.listener(|this, event: &gpui::MouseDownEvent, _, cx| {
                this.key_guard.end();
                if this.eq_presets.takes_press(event.click_count) {
                    cx.stop_propagation();
                }
            }))
            .relative()
            .size_full()
            .gap(px(tokens::GAP))
            .child(measure);
        if !strips {
            return root.children(content);
        }
        root.child(
            div()
                .id("mixer-strips-page")
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .gap(px(tokens::GAP))
                .restrict_scroll_to_axis()
                .on_scroll(cx.listener(|this, _, _, _| this.panel_scroll = None))
                .overflow_y_revealing()
                .track_scroll(&self.page_scroll)
                .child(v_flex().flex_none().gap(px(tokens::GAP)).children(content))
                .children(strip_panel),
        )
    }
}

impl MixerSection {
    /// The header row: the output picker, the device's balance button and, at the edge, the
    /// button that opens the device rows (none when there are none, or in strips, which always
    /// show them). In strips the input picker takes its right half, after a thin line, and the
    /// sort button ends the line after another.
    fn render_header(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let strips = self.strips(cx);
        let line = || {
            div()
                .w(px(tokens::DIVIDER))
                .h(px(tokens::ICON_BUTTON))
                .flex_none()
                .bg(cx.theme().border)
        };
        let input = (strips && self.model.read(cx).master_rows(true).input_picker).then(|| {
            [
                line(),
                picker_cell(master::device_picker(
                    &self.model,
                    "mixer-input",
                    AudioSide::Input,
                    true,
                    cx,
                )),
            ]
        });
        let controls_model = self.model.clone();
        let offers_controls = self.model.read(cx).device_rows().any() && !strips;
        let controls = offers_controls.then(|| {
            let open = self.model.read(cx).handle.device_controls_open();
            let (icon, tooltip) = logic::device_controls_toggle(open);
            icon_button("mixer-device-controls", icon, tooltip)
                .debug_selector(|| "mixer-device-controls".into())
                .flex_none()
                .on_first_click(move |_, _, cx| {
                    controls_model.update(cx, |model, cx| {
                        model.set_device_controls_open(!open, cx);
                    });
                })
        });
        let balance_model = self.model.clone();
        let output_balance = self.model.read(cx).output_balance;
        let balance_open = self.model.read(cx).extra_open == Some(ExtraRow::DeviceBalance);
        let balance = logic::balance_button(output_balance, balance_open)
            .filter(|_| !strips)
            .map(|lit| {
                let changed = output_balance.is_some_and(logic::balance_changed);
                let tooltip = logic::changed_tooltip(
                    t!("audio.balance.tooltip"),
                    changed,
                    t!("audio.processing.balance"),
                );
                let button = changing_button("mixer-balance".into(), balance_icon(), tooltip);
                let button =
                    lit_while_open(button, "mixer-balance", lit).on_first_click(move |_, _, cx| {
                        balance_model.update(cx, |model, cx| {
                            model.toggle_extra(ExtraRow::DeviceBalance, cx);
                        });
                    });
                with_changed_bar(button, "changed-balance-device".into(), changed, cx)
            });
        h_flex()
            .h(px(tokens::ICON_BUTTON))
            .flex_none()
            .min_w_0()
            .gap_1()
            .child(picker_cell(output_picker(
                &self.model,
                "mixer-output",
                true,
                cx,
            )))
            .children(input.into_iter().flatten())
            .children(balance)
            .children(controls)
            .children(strips.then(line))
            .children(strips.then(|| self.render_sort_button(cx)))
    }

    /// The rows' line between the device rows and the apps, ending in the sort toggle at the
    /// rows' right edge; kept without apps, so nothing moves when the first one appears.
    fn render_divider(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        h_flex()
            .h(px(tokens::ICON_BUTTON))
            .flex_none()
            .px_1()
            .gap_1()
            .items_center()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h(px(tokens::DIVIDER))
                    .bg(cx.theme().border),
            )
            .child(self.render_sort_button(cx))
    }

    /// The toggle between the fixed order and playing apps first.
    fn render_sort_button(&self, cx: &Context<Self>) -> gpui::AnyElement {
        let mode = self.model.read(cx).sort;
        let model = self.model.clone();
        icon_button(
            "mixer-sort",
            Lucide::ArrowDownWideNarrow,
            sort_tooltip(mode),
        )
        .debug_selector(|| "mixer-sort".into())
        .flex_none()
        .selected(mode == SortMode::ActiveFirst)
        .on_first_click(move |_, _, cx| {
            let mode = match mode {
                SortMode::Fixed => SortMode::ActiveFirst,
                SortMode::ActiveFirst => SortMode::Fixed,
            };
            let save = model.update(cx, |model, cx| {
                model.set_sort_mode(mode, cx);
                model.on_sort_change.clone()
            });
            if let Some(save) = save {
                save(mode, cx);
            }
        })
        .into_any_element()
    }
}

/// A balance row: "L", the slider, "R", `balance` as text and a reset to the centre, which
/// calls `on_reset`. `id` keeps the element ids of each row apart; `name` tells a screen reader
/// what the slider is and whose.
fn balance_row(
    id: &str,
    name: String,
    slider: &Entity<SliderState>,
    balance: i32,
    on_reset: impl Fn(&mut App) + 'static,
    cx: &App,
) -> gpui::Stateful<gpui::Div> {
    let theme = cx.theme();
    let side = |text: String| div().flex_none().child(text);
    let row = format!("{id}-row");
    h_flex()
        .id(SharedString::from(row.clone()))
        .debug_selector(move || row)
        .h(px(BALANCE_ROW_HEIGHT))
        .flex_none()
        .gap_2()
        .px_1()
        .text_size(px(tokens::TEXT_SMALL))
        .text_color(theme.muted_foreground)
        .child(side(t!("audio.balance.left_side")))
        .child(div().flex_1().min_w_0().child(named_slider(slider, name)))
        .child(side(t!("audio.balance.right_side")))
        .child(
            div()
                .w(px(BALANCE_LABEL_WIDTH))
                .flex_none()
                .text_right()
                .text_color(theme.foreground)
                .child(balance_label(balance)),
        )
        .child(
            Button::new(SharedString::from(format!("{id}-reset")))
                .debug_selector(|| format!("{id}-reset"))
                .label(t!("audio.balance.reset"))
                .ghost()
                .xsmall()
                .flex_none()
                .disabled(!logic::balance_changed(balance))
                .tooltip(toolcrab_ui::tooltip::text(t!(
                    "audio.balance.reset_tooltip"
                )))
                .on_first_click(move |_, _, cx| on_reset(cx)),
        )
}

/// A change to an equalizer from its row or panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum EqChange {
    Pick(EqChip),
    /// A band (lowest first) to this many dB.
    Band(usize, i8),
    Reset,
    /// These as the own points.
    Points(EqPoints),
}

/// The button of `chip`, filled and reported as pressed while `on`. It cuts a name too long for
/// it with "…"; a screen reader reads the whole one.
///
/// Decision record: `docs/adr/0031-audio-gpui-workarounds.md`.
fn eq_chip(chip: EqChip, on: bool, presets: &Presets) -> Button {
    #[cfg(test)]
    tests::PRESSED_CHIPS.with_borrow_mut(|chips| chips.push((chip, on)));
    let button = Button::new(SharedString::from(format!("eq-{}", chip.id())))
        .label(chip.label(presets))
        .xsmall()
        .w_full()
        .border_1()
        .selected(on)
        .toggled(on)
        .when_some(chip.description(), |this, description| {
            this.tooltip(toolcrab_ui::tooltip::text(description))
        });
    if on {
        button.primary()
    } else {
        button.outline()
    }
}

/// An equalizer row: the `switch` line; the chips of `shown` in its mode with the user's
/// `presets` (a click calls `on_pick`), the `preset_cells` and "Reset" (calls `on_reset`) on as
/// many lines as a mixer `width` points wide needs ([`logic::equalizer_lines`]); under them
/// `body`, the band sliders or the graph. `name` tells a screen reader whose equalizer the controls
/// inside belong to.
fn equalizer_row(
    (id, name): (String, String),
    (shown, mode, presets): (&EqShown, EqMode, &Presets),
    (switch, preset_cells): (impl IntoElement, Vec<gpui::AnyElement>),
    body: gpui::AnyElement,
    width: f32,
    on_pick: impl Fn(EqChip, &mut App) + 'static,
    on_reset: impl Fn(&mut Window, &mut App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    let on_pick = Rc::new(on_pick);
    let (_, per_line) = logic::equalizer_lines(shown.cells(presets.list().len()), width);
    let chips = shown.chips(mode, presets).into_iter().map(|(chip, on)| {
        let on_pick = on_pick.clone();
        // The cell owns the width: a button's flex basis grows by its border.
        let cell = chip_cell()
            .debug_selector(move || format!("eq-chip-{}", chip.id()))
            .id(SharedString::from(format!("eq-cell-{}", chip.id())))
            .when_some(chip.name_tooltip(presets), |cell, name| {
                cell.tooltip(move |window, cx| {
                    Tooltip::new(toolcrab_ui::tooltip::text(&name)).build(window, cx)
                })
            });
        cell.child(eq_chip(chip, on, presets).on_first_click(move |_, _, cx| on_pick(chip, cx)))
            .into_any_element()
    });
    let reset = chip_cell().child(
        Button::new("eq-reset")
            .debug_selector(|| "eq-reset".into())
            .label(t!("audio.equalizer.reset"))
            .ghost()
            .xsmall()
            .w_full()
            .border_1()
            .disabled(!shown.reset_enabled(mode))
            .tooltip(toolcrab_ui::tooltip::text(match mode {
                EqMode::Sliders => t!("audio.equalizer.reset_tooltip"),
                EqMode::Points => t!("audio.equalizer.reset_points_tooltip"),
            }))
            .on_first_click(move |_, window, cx| on_reset(window, cx)),
    );
    let mut cells = chips
        .chain(preset_cells)
        .chain([reset.into_any_element()])
        .peekable();
    let lines = std::iter::from_fn(move || {
        cells.peek()?;
        let line: Vec<_> = cells.by_ref().take(per_line).collect();
        let filled = line.len();
        Some(
            h_flex()
                .h(px(BALANCE_ROW_HEIGHT))
                .gap_1()
                .children(line)
                .children((filled..per_line).map(|_| chip_cell())),
        )
    });
    v_flex()
        .debug_selector(|| "equalizer-row".into())
        .id(SharedString::from(id))
        .role(Role::Group)
        .aria_label(name)
        .key_context(EQUALIZER_CONTEXT)
        .flex_none()
        .gap_1()
        .px_1()
        .child(switch)
        .children(lines)
        .child(body)
}

/// The element id of `target`'s equalizer block.
fn equalizer_id(target: &EqTarget) -> String {
    match target {
        EqTarget::Master => "master-equalizer-row".to_string(),
        EqTarget::App(key) => format!("equalizer-row-{key}"),
    }
}

/// The words of a state line, read by a screen reader apart from the mark and the button beside
/// them.
fn processing_note(line: processing::Line) -> gpui::Stateful<gpui::Div> {
    let text = SharedString::from(line.text());
    div()
        .debug_selector(|| "eq-processing-note".into())
        .id("eq-processing-note")
        .role(Role::Status)
        .aria_label(text.clone())
        .flex_1()
        .min_w_0()
        .line_clamp(2)
        .child(text)
}

/// The height of [`render_problem`] in an equalizer row `width` points wide.
///
/// Decision record: `docs/adr/0096-section-and-row-layout.md`.
fn problem_height(text: &str, width: f32, cx: &App) -> f32 {
    failure_height(text, width - 2.0 * logic::ROW_PADDING, cx)
}

/// The line that says why a part of an app's setting is not heard, at the end of its equalizer
/// row.
fn render_problem(text: String, cx: &App) -> gpui::Stateful<gpui::Div> {
    failure_line("eq-problem", Tone::Warning, text, cx)
}

/// `element` as the group of `owner`'s controls: a screen reader says the name when it enters
/// them, so the buttons keep their short names. One with a click handler needs
/// [`pressable_owner_group`].
fn owner_group(element: gpui::Stateful<gpui::Div>, owner: String) -> gpui::Stateful<gpui::Div> {
    #[cfg(test)]
    tests::OWNERS.with_borrow_mut(|owners| owners.push(owner.clone()));
    element.role(Role::Group).aria_label(owner)
}

/// [`owner_group`] for an element that takes clicks. `on_press` answers a click and a screen
/// reader's press, for which gpui would click the element's centre, a volume slider.
fn pressable_owner_group(
    element: gpui::Stateful<gpui::Div>,
    owner: String,
    on_press: impl Fn(&mut Window, &mut App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    let on_press = Rc::new(on_press);
    #[cfg(test)]
    tests::PRESSES.with_borrow_mut(|presses| {
        presses.insert(owner.clone(), on_press.clone());
    });
    let clicked = on_press.clone();
    owner_group(element, owner)
        .on_first_click(move |_, window, cx| clicked(window, cx))
        .on_a11y_action(gpui::accesskit::Action::Click, move |_, window, cx| {
            on_press(window, cx)
        })
}

/// A mixer button that can have the bar of [`with_changed_bar`]; `tooltip` is also its name for a
/// screen reader.
fn changing_button(id: String, icon: impl Into<gpui_component::Icon>, tooltip: String) -> Button {
    #[cfg(test)]
    tests::BUTTON_WORDS.with_borrow_mut(|buttons| buttons.insert(id.clone(), tooltip.clone()));
    let selector = id.clone();
    icon_button(SharedString::from(id), icon, tooltip)
        .debug_selector(move || selector)
        .flex_none()
}

/// Lights `button` (its id is `id`) while the row it opens is `open`; that its setting changes
/// the sound is the bar's to say.
fn lit_while_open(button: Button, id: &str, open: bool) -> Button {
    #[cfg(test)]
    tests::LIT_BUTTONS.with_borrow_mut(|buttons| buttons.insert(id.to_string(), open));
    #[cfg(not(test))]
    let _ = id;
    button.selected(open)
}

/// A button that opens an equalizer; its tooltip and its name for a screen reader also say that
/// the equalizer changes the sound while `processed`.
fn equalizer_button(id: String, tooltip: String, processed: bool) -> Button {
    let tooltip = logic::changed_tooltip(tooltip, processed, t!("audio.processing.mark"));
    changing_button(id, Lucide::SlidersVertical, tooltip)
}

/// [`with_changed_bar`] for the button that opens an equalizer; `id` is the row's.
fn with_processed_bar(button: Button, id: &str, processed: bool, cx: &App) -> gpui::Div {
    with_changed_bar(button, format!("processed-{id}"), processed, cx)
}

/// `button` (an icon button) with the bar under it while what it sets changes the sound
/// (`changed`): over nothing, moving nothing and taking no clicks. `selector` finds the bar in
/// tests.
fn with_changed_bar(
    button: impl IntoElement,
    selector: String,
    changed: bool,
    cx: &App,
) -> gpui::Div {
    div()
        .relative()
        .flex_none()
        .child(button)
        .when(changed, |this| {
            this.child(
                div()
                    .debug_selector(move || selector)
                    .absolute()
                    .top(px(tokens::ICON_BUTTON + CHANGED_BAR_GAP))
                    .left(px((tokens::ICON_BUTTON - CHANGED_BAR_WIDTH) / 2.0))
                    .w(px(CHANGED_BAR_WIDTH))
                    .h(px(CHANGED_BAR_HEIGHT))
                    .rounded_full()
                    .bg(cx.theme().info),
            )
        })
}

/// A volume or balance slider; `name` tells a screen reader what it is and whose.
fn named_slider(state: &Entity<SliderState>, name: String) -> Slider {
    #[cfg(test)]
    tests::SLIDER_NAMES.with_borrow_mut(|names| names.push(name.clone()));
    Slider::new(state).accessibility_label(name)
}

/// The equalizer row's band columns, sharing the row's width: the value, the vertical slider
/// (up boosts) and the frequency, over a mark at 0 dB.
fn band_sliders(sliders: &[Entity<SliderState>; BANDS], cx: &App) -> gpui::Div {
    let theme = cx.theme();
    let label = || {
        div()
            .h(px(logic::EQ_LABEL_HEIGHT))
            .line_height(px(logic::EQ_LABEL_HEIGHT))
            .text_size(px(tokens::TEXT_SMALL))
            .text_center()
    };
    let zero = div()
        .absolute()
        .left_0()
        .right_0()
        .top(px(logic::EQ_LABEL_HEIGHT
            + logic::EQ_THUMB_ROOM
            + logic::EQ_TRACK_HEIGHT / 2.0))
        .h(px(1.0))
        .bg(theme.muted_foreground.opacity(0.4));
    h_flex()
        .relative()
        .h(px(logic::EQ_SLIDERS_HEIGHT))
        .child(zero)
        .children(sliders.iter().zip(BAND_HZ).map(|(slider, hz)| {
            let db = logic::band_from_slider(slider.read(cx).value().end());
            chip_cell().child(
                v_flex()
                    .items_center()
                    .child(
                        label()
                            .w(px(logic::EQ_VALUE_WIDTH))
                            .font_family(theme.mono_font_family.clone())
                            .text_color(theme.foreground)
                            .child(logic::band_value_text(db)),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(logic::EQ_TRACK_HEIGHT + 2.0 * logic::EQ_THUMB_ROOM))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                Slider::new(slider)
                                    .vertical()
                                    .h(px(logic::EQ_TRACK_HEIGHT))
                                    .accessibility_label(logic::band_accessibility_label(hz)),
                            ),
                    )
                    .child(
                        label()
                            .w_full()
                            .text_color(theme.muted_foreground)
                            .child(logic::band_label(hz)),
                    ),
            )
        }))
}

/// One equal share of a chip line, whatever its chip shows.
fn chip_cell() -> gpui::Div {
    div().flex_1().flex_basis(px(0.)).min_w_0()
}

/// Called with the device picked in a device menu (`None`: "System default").
type OnPick = Rc<dyn Fn(Option<String>, &mut App)>;

/// `element` with [`MixerSection::pressed`] set while a pointer button is down on it; seen
/// before its controls handle the press (they stop it from bubbling).
fn tracking_press(
    element: gpui::Stateful<gpui::Div>,
    cx: &Context<MixerSection>,
) -> gpui::Stateful<gpui::Div> {
    let set_pressed = |entity: Entity<MixerSection>, pressed: bool, cx: &mut App| {
        entity.update(cx, |this, cx| {
            if this.pressed != pressed {
                this.pressed = pressed;
                cx.notify();
            }
        });
    };
    let (press, release, release_out) = (cx.entity(), cx.entity(), cx.entity());
    element
        .capture_any_mouse_down(move |_, _, cx| set_pressed(press.clone(), true, cx))
        .capture_any_mouse_up(move |_, _, cx| set_pressed(release.clone(), false, cx))
        .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
            set_pressed(release_out.clone(), false, cx)
        })
}

/// A slider change belongs to a drag: a pointer held on a mixer control (`pressed`) or a
/// finger moves it. An assistive technology's step has no end event, so it is a change of
/// its own and keeps no drag start.
fn drags(pressed: bool, window: &Window) -> bool {
    pressed || window.last_input_was_touch()
}

fn device_menu(menu: PopupMenu, lines: Vec<logic::MenuLine>, on_pick: OnPick) -> PopupMenu {
    lines.into_iter().fold(menu, |menu, line| {
        let on_pick = on_pick.clone();
        let uid = line.uid.clone();
        menu.item(
            PopupMenuItem::new(line.label)
                .checked(line.checked)
                .disabled(!line.enabled)
                .on_first_click(move |_, _, cx| on_pick(uid.clone(), cx)),
        )
    })
}

/// A device picker taking the rest of its line, cut where it does not fit.
fn picker_cell(picker: impl IntoElement) -> gpui::Div {
    div().flex_1().min_w_0().overflow_hidden().child(picker)
}

/// The text shown where no app plays sound, centred; the caller sets its size.
fn empty_state(cx: &App) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(tokens::TEXT_BODY))
        .text_color(cx.theme().muted_foreground)
        .child(t!("audio.mixer.empty"))
}

/// The system output picker: the current device's icon (and name), a menu of the devices.
fn output_picker(
    model: &Entity<AudioModel>,
    id: &'static str,
    with_name: bool,
    cx: &App,
) -> impl IntoElement + use<> {
    master::device_picker(model, id, AudioSide::Output, with_name, cx)
}

pub const OUTPUT_ID: &str = "audio.output";

/// The quick-strip item: the current output device; a click opens the device menu.
pub fn output_quick_item(model: Entity<AudioModel>, cx: &mut App) -> QuickItem {
    let view = cx.new(|cx| QuickOutput {
        _model: cx.observe(&model, |_, _, cx| cx.notify()),
        model,
    });
    QuickItem {
        id: OUTPUT_ID,
        title_key: toolcrab_ui::key!("audio.quick.output.title"),
        view: view.into(),
        shape: QuickShape::TOGGLE,
    }
}

struct QuickOutput {
    model: Entity<AudioModel>,
    _model: Subscription,
}

impl Render for QuickOutput {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        output_picker(&self.model, "quick-output-device", false, cx)
    }
}

/// The output-device widget of the island's panel: the current device's icon and name. A
/// click opens the mixer tab with `show_section`; the device is switched there.
pub fn output_widget(
    model: Entity<AudioModel>,
    show_section: ShowSection,
    cx: &mut App,
) -> AnyView {
    cx.new(|cx| OutputWidget {
        _model: cx.observe(&model, |_, _, cx| cx.notify()),
        model,
        show_section,
    })
    .into()
}

struct OutputWidget {
    model: Entity<AudioModel>,
    show_section: ShowSection,
    _model: Subscription,
}

impl Render for OutputWidget {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let handle = &self.model.read(cx).handle;
        let default = handle.default_device(AudioSide::Output);
        let current = logic::CurrentDevice::of(&default, &handle.outputs().0);
        let icon = current.output_icon();
        let choosable = handle
            .capabilities()
            .offers(Some(toolcrab_platform::Capability::OutputChoice));
        let tooltip = logic::output_widget_tooltip(&current, choosable);
        let name = logic::output_name(&current);
        #[cfg(test)]
        tests::DEVICE_TEXTS.with_borrow_mut(|texts| {
            texts.insert("widget-output-device", (name.clone(), tooltip.clone()));
        });
        let show_section = self.show_section.clone();
        h_flex().size_full().min_w_0().child(
            Button::new("widget-output-device")
                .debug_selector(|| "widget-output-device".into())
                .icon(icon)
                .label(name)
                .ghost()
                .small()
                .tab_stop(true)
                .tooltip(toolcrab_ui::tooltip::text(tooltip))
                .on_first_click(move |_, window, cx| {
                    show_section("audio", window, cx);
                }),
        )
    }
}

pub const OUTPUT_MUTE_ID: &str = "audio.output_mute";
pub const MIC_MUTE_ID: &str = "audio.mic_mute";

/// The audio feature's quick-strip items: the master (system output) mute and the microphone
/// mute. Each follows the model (and so outside changes).
pub fn quick_items(model: Entity<AudioModel>, cx: &mut App) -> Vec<QuickItem> {
    [
        (
            OUTPUT_MUTE_ID,
            toolcrab_ui::key!("audio.quick.output_mute.title"),
            AudioSide::Output,
        ),
        (
            MIC_MUTE_ID,
            toolcrab_ui::key!("audio.quick.mic_mute.title"),
            AudioSide::Input,
        ),
    ]
    .into_iter()
    .map(|(id, title, side)| {
        let model = model.clone();
        let view = cx.new(|cx| QuickMuteButton::new(model, side, cx));
        QuickItem {
            id,
            title_key: title,
            view: view.into(),
            shape: QuickShape::TOGGLE,
        }
    })
    .collect()
}

/// A quick-strip toggle for the output or the microphone mute.
struct QuickMuteButton {
    model: Entity<AudioModel>,
    side: AudioSide,
    _model: Subscription,
}

impl QuickMuteButton {
    fn new(model: Entity<AudioModel>, side: AudioSide, cx: &mut Context<Self>) -> Self {
        Self {
            _model: cx.observe(&model, |_, _, cx| cx.notify()),
            model,
            side,
        }
    }
}

impl Render for QuickMuteButton {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let handle = &self.model.read(cx).handle;
        let mute = handle.device_mute(self.side);
        let device = handle.default_device(self.side);
        let (id, icon_on, icon_off, (tooltip, muted, disabled)) = match self.side {
            AudioSide::Output => (
                "quick-output-mute",
                Lucide::VolumeX,
                Lucide::Volume2,
                logic::mute_all_button(&mute, &device),
            ),
            AudioSide::Input => (
                "quick-mic-mute",
                Lucide::MicOff,
                Lucide::Mic,
                logic::mic_button(&mute, &device),
            ),
        };
        #[cfg(test)]
        tests::MUTE_TOOLTIPS.with_borrow_mut(|texts| texts.insert(id.to_string(), tooltip.clone()));
        let icon = if muted { icon_on } else { icon_off };
        let (model, side) = (self.model.clone(), self.side);
        toolcrab_ui::quick_toggle(id, icon, false, muted, tooltip)
            .debug_selector(move || id.into())
            .disabled(disabled)
            .on_first_click(move |_, _, cx| {
                master::toggle_device_mute(&model, side, cx);
            })
    }
}

/// A narrow row's spectrum meter, [`METER_WIDTH`] wide: bottom-aligned bars, low bands at the
/// left, `lit` ones in `lit`, the others in `dim`. Squeezed below its width, it loses its
/// lowest bands.
fn level_meter(bars: &[logic::MeterBar], lit: gpui::Hsla, dim: gpui::Hsla) -> impl IntoElement {
    h_flex()
        .w(px(METER_WIDTH))
        .min_w_0()
        .overflow_hidden()
        .h(px(METER_HEIGHT))
        .items_end()
        .justify_end()
        .gap(px(METER_BAR_GAP))
        .children(bars.iter().map(|bar| {
            div()
                .flex_none()
                .w(px(METER_BAR_WIDTH))
                .h(px(METER_HEIGHT * bar.height))
                .rounded(px(1.0))
                .bg(if bar.lit { lit } else { dim })
        }))
}

/// Full height of the level indicator.
const INDICATOR_HEIGHT: f32 = 10.0;

/// Three bottom-aligned bars whose heights (shares of [`INDICATOR_HEIGHT`]) follow the level.
fn level_indicator(bars: [f32; 3], color: gpui::Hsla) -> impl IntoElement {
    h_flex()
        .flex_none()
        .h(px(INDICATOR_HEIGHT))
        .items_end()
        .gap(px(1.0))
        .children(bars.map(|share| {
            div()
                .w(px(2.0))
                .h(px(INDICATOR_HEIGHT * share))
                .rounded(px(1.0))
                .bg(color)
        }))
}

/// An inline notice for a missing permission: what is off, and a button that asks for it.
struct Notice {
    id: &'static str,
    text: String,
    open: String,
    open_tooltip: String,
    ask: Rc<dyn Fn(&mut App)>,
}

/// The notice shown when the audio server refused a tap (permission missing). The system says
/// nothing of the permission, so its button opens the settings and the refused taps are tried
/// again each second for as long as a permission watch lasts.
fn audio_capture_notice(handle: AudioHandle) -> Notice {
    Notice {
        id: "open-audio-privacy",
        text: t!("audio.permission.text"),
        open: t!("audio.permission.open"),
        open_tooltip: t!("audio.permission.open_tooltip"),
        ask: Rc::new(move |_| {
            if let Err(error) = toolcrab_platform::open_system_settings(
                toolcrab_platform::SystemSetting::AudioCapture,
            ) {
                log::error!("{error:#}");
            }
            handle.retry_refused_for(toolcrab_ui::permission::POLL_FOR);
        }),
    }
}

/// The notice under the microphone's row while access is off: the shared request (the prompt,
/// else the Microphone settings) and its watch.
fn microphone_notice() -> Notice {
    Notice {
        id: "open-microphone-privacy",
        text: t!("audio.microphone_permission.text"),
        open: t!("audio.microphone_permission.open"),
        open_tooltip: t!("audio.microphone_permission.open_tooltip"),
        ask: Rc::new(|cx| {
            toolcrab_ui::permission::ask(toolcrab_ui::permission::Asked::Microphone, cx);
        }),
    }
}

/// The note that other apps are lowered while a dictation records: the info tone's icon and
/// colour, framed like the other notices.
fn render_ducked(cx: &App) -> impl IntoElement + use<> {
    use toolcrab_ui::attention::{Tone, colour, icon};
    let info = colour(Tone::Info, cx);
    h_flex()
        .flex_none()
        .gap_1()
        .px_2()
        .py_1()
        .rounded(px(tokens::RADIUS_CONTROL))
        .border_1()
        .border_color(info)
        .text_size(px(tokens::TEXT_SMALL))
        .text_color(info)
        .child(gpui_component::Icon::from(icon(Tone::Info)).small())
        .child(div().flex_1().min_w_0().child(t!("audio.mixer.ducked")))
}

fn render_notice(notice: Notice, cx: &App) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let ask = notice.ask;
    v_flex()
        .h(px(tokens::NOTICE_HEIGHT))
        .flex_none()
        .gap_1()
        .p_2()
        .rounded(px(tokens::RADIUS_CONTROL))
        .border_1()
        .border_color(theme.warning)
        .text_size(px(tokens::TEXT_SMALL))
        .child(notice.text)
        .child(
            Button::new(notice.id)
                .debug_selector(move || notice.id.into())
                .icon(Lucide::ExternalLink)
                .label(notice.open)
                .xsmall()
                .tooltip(toolcrab_ui::tooltip::text(notice.open_tooltip))
                .on_first_click(move |_, _, cx| ask(cx)),
        )
}

impl MixerSection {
    /// An app's mute button: the speaker, crossed and red while muted, with the bar while the
    /// volume changes the sound now. A denied app has no volume of its own, so no bar either.
    fn mute_button(&self, app: &AudioApp, cx: &Context<Self>) -> gpui::Div {
        let key = row_key(app);
        let changed = logic::volume_heard(app);
        let mute_app = app.clone();
        let entity = cx.entity();
        let icon = if app.muted {
            Lucide::VolumeX
        } else {
            Lucide::Volume2
        };
        let tooltip = logic::changed_tooltip(
            mute_tooltip(app.muted),
            changed,
            t!("audio.processing.volume"),
        );
        let button = changing_button(format!("mute-{key}"), icon, tooltip)
            .when(app.muted, |this| this.danger())
            .disabled(!app.controllable)
            .on_first_click(move |_, _, cx| {
                entity.update(cx, |this, cx| this.toggle_mute(&mute_app, cx));
            });
        with_changed_bar(button, format!("changed-volume-{key}"), changed, cx)
    }

    /// `app`'s output device button: the chosen device's icon (dimmed while it is away) and a
    /// menu of the devices, with the bar while the app plays on its own; only where
    /// [`logic::app_output_offered`].
    fn app_device_button(&self, app: &AudioApp, cx: &Context<Self>) -> impl IntoElement + use<> {
        let key = row_key(app);
        let (devices, _) = self.model.read(cx).handle.outputs();
        let icon = app.output.as_ref().map_or(Lucide::Speaker, |chosen| {
            devices
                .iter()
                .find(|device| device.uid == chosen.uid)
                .map_or(Lucide::Speaker, |device| {
                    logic::transport_icon(device.transport)
                })
        });
        let dim = app.output.as_ref().is_some_and(|chosen| !chosen.connected);
        let handle = self.model.read(cx).handle.clone();
        let bundle = app.key().unwrap_or_default();
        let chosen = app.output.clone();
        let button = changing_button(
            format!("device-{key}"),
            icon,
            logic::app_device_tooltip(app.output.as_ref()),
        )
        .tab_stop(true)
        .when(dim, |this| this.opacity(0.5));
        #[cfg(test)]
        tests::LIT_BUTTONS.with_borrow_mut(|buttons| {
            buttons.insert(format!("device-{key}"), button.is_selected())
        });
        let button = button.menu_on_first_click(Anchor::TopLeft, move |menu, _, _| {
            let (devices, _) = handle.outputs();
            let lines = logic::app_device_menu(&devices, chosen.as_ref());
            let handle = handle.clone();
            let bundle = bundle.clone();
            device_menu(
                menu,
                lines,
                Rc::new(move |uid, _| {
                    if let Err(error) = handle.set_app_output(&bundle, uid.as_deref()) {
                        log::error!("{error}");
                    }
                }),
            )
        });
        let changed = logic::output_heard(app);
        with_changed_bar(button, format!("changed-output-{key}"), changed, cx)
    }

    /// `app`'s play / pause button; `None` when no player was found for it.
    fn playback_button(&self, app: &AudioApp, cx: &Context<Self>) -> Option<Button> {
        let playback = app.playback.as_ref()?;
        let play_app = app.clone();
        let play_entity = cx.entity();
        let (icon, tooltip) = if playback.playing {
            (Lucide::Pause, t!("media.play.pause"))
        } else {
            (Lucide::Play, t!("media.play.play"))
        };
        Some(
            icon_button(
                SharedString::from(format!("play-{}", row_key(app))),
                icon,
                tooltip,
            )
            .debug_selector(|| format!("play-{}", row_key(app)))
            .flex_none()
            .on_first_click(move |_, _, cx| {
                play_entity.update(cx, |this, cx| this.toggle_playback(&play_app, cx));
            }),
        )
    }

    /// `app`'s icon at the rows' and strips' size; `None` before it is fetched or without one.
    fn app_icon(&self, app: &AudioApp, cx: &App) -> Option<gpui::AnyElement> {
        let image = app
            .key()
            .and_then(|id| self.model.read(cx).icons.get(&id).cloned().flatten())?;
        Some(
            img(image)
                .size(px(tokens::APP_ICON))
                .flex_none()
                .object_fit(ObjectFit::Contain)
                .into_any_element(),
        )
    }

    /// Decision record: `docs/adr/0034-audio-mixer-layout.md`.
    fn render_row(
        &self,
        app: &AudioApp,
        extra_open: Option<AppExtra>,
        layout: RowLayout,
        order: &Sortable,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let key = row_key(app);
        let selected = self.selected.as_deref() == Some(key.as_str());
        let level = self.levels.get(&key).copied().unwrap_or(0.0);
        let boosted = shows_boost(app);
        let boost_lost = logic::boost_lost(app);
        let controllable = app.controllable;
        let reason = logic::reason_label(app).map(SharedString::from);
        let slider = self.sliders.get(&key).map(|slider| slider.state.clone());
        let entity = cx.entity();
        let icon = self.app_icon(app, cx).unwrap_or_else(|| {
            div()
                .size(px(tokens::APP_ICON))
                .flex_none()
                .into_any_element()
        });
        let name = h_flex()
            .id(SharedString::from(format!("name-{key}")))
            .w(px(match layout {
                RowLayout::Narrow => NARROW_NAME_WIDTH,
                RowLayout::Wide => NAME_WIDTH,
            }))
            .flex_none()
            .gap_1()
            .items_center()
            .text_size(px(match layout {
                RowLayout::Narrow => tokens::TEXT_SMALL,
                RowLayout::Wide => tokens::TEXT_BODY,
            }))
            .child(div().min_w_0().truncate().child(app.name.clone()))
            .children(self.problem_mark(&key, app, cx))
            .when_some(
                bar_heights(level, bar_time(self.epoch.elapsed()))
                    .filter(|_| layout == RowLayout::Wide),
                |this, bars| this.child(level_indicator(bars, theme.success)),
            )
            .when_some(reason.clone(), |this, reason| {
                this.tooltip(move |window, cx| {
                    Tooltip::new(toolcrab_ui::tooltip::text(reason.clone())).build(window, cx)
                })
            });

        let slider_tip = match reason
            .clone()
            .filter(|_| !controllable || app.boost_problem.is_some())
        {
            Some(reason) => reason,
            None => SharedString::from(t!("audio.row.slider")),
        };
        let mark = div()
            .absolute()
            .left(relative(0.5))
            .top(px(6.0))
            .w(px(1.0))
            .h(px(12.0))
            .bg(theme.muted_foreground.opacity(0.6));
        let slider = div()
            .debug_selector(|| format!("mixer-control-{key}"))
            .id(SharedString::from(format!("slider-{key}")))
            .relative()
            .flex_1()
            .min_w_0()
            .child(mark)
            .when_some(slider, |this, state| {
                this.child(
                    named_slider(&state, logic::app_volume_name(app))
                        .disabled(!controllable)
                        .when(boosted, |this| this.bg(theme.warning)),
                )
            })
            .tooltip(move |window, cx| {
                Tooltip::new(toolcrab_ui::tooltip::text(slider_tip.clone())).build(window, cx)
            });

        let value = || {
            div()
                .flex_none()
                .font_family(theme.mono_font_family.clone())
                .text_size(px(tokens::TEXT_SMALL))
                .text_color(if boosted {
                    theme.warning
                } else {
                    theme.muted_foreground
                })
                .when(boost_lost, |this| this.line_through())
        };
        let percent = value()
            .w(px(PERCENT_WIDTH))
            .text_right()
            .child(percent_text(app.volume));
        let db = value().w(px(DB_WIDTH)).child(logic::db_note(app.volume));

        let reset_app = app.clone();
        let reset_entity = entity.clone();
        let reset = if shows_reset(app) && controllable {
            icon_button(
                SharedString::from(format!("reset-{key}")),
                Lucide::RotateCcw,
                t!("audio.row.reset"),
            )
            .debug_selector(|| format!("reset-{key}"))
            .on_first_click(move |_, _, cx| {
                reset_entity.update(cx, |this, cx| this.reset(&reset_app, cx));
            })
            .into_any_element()
        } else {
            div()
                .size(px(tokens::ICON_BUTTON))
                .flex_none()
                .into_any_element()
        };

        let toggle = |extra: AppExtra| {
            let model = self.model.clone();
            let open_key = key.clone();
            move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
                model.update(cx, |model, cx| {
                    model.toggle_extra(ExtraRow::App(open_key.clone(), extra), cx);
                });
            }
        };
        let empty_slot = || {
            div()
                .size(px(tokens::ICON_BUTTON))
                .flex_none()
                .into_any_element()
        };
        let balance_open = extra_open == Some(AppExtra::Balance);
        let balance = logic::row_balance_button(app, balance_open).map(|lit| {
            let id = format!("balance-{key}");
            let tooltip = logic::row_balance_tooltip(app.balance);
            let button = changing_button(id.clone(), balance_icon(), tooltip);
            let button = lit_while_open(button, &id, lit).on_first_click(toggle(AppExtra::Balance));
            let changed = logic::balance_heard(app);
            with_changed_bar(button, format!("changed-balance-{key}"), changed, cx)
                .into_any_element()
        });
        let balance = balance.unwrap_or_else(empty_slot);
        let slots = self.model.read(cx).handle.row_slots();
        let equalizer_open = extra_open == Some(AppExtra::Equalizer);
        let equalizer = slots.equalizer.then(|| {
            logic::row_equalizer_button(app, equalizer_open).map_or_else(empty_slot, |lit| {
                let processed = self.app_processed(app, cx);
                let id = format!("equalizer-{key}");
                let button = equalizer_button(
                    id.clone(),
                    logic::row_equalizer_tooltip(app, &self.model.read(cx).presets),
                    processed,
                );
                let button =
                    lit_while_open(button, &id, lit).on_first_click(toggle(AppExtra::Equalizer));
                with_processed_bar(button, &key, processed, cx).into_any_element()
            })
        });

        let device = logic::app_output_offered(app, slots.device)
            .then(|| self.app_device_button(app, cx).into_any_element());
        let device = slots.device.then(|| device.unwrap_or_else(empty_slot));
        let mute = self.mute_button(app, cx);

        let playback = slots.playback.then(|| {
            self.playback_button(app, cx)
                .map_or_else(empty_slot, IntoElement::into_any_element)
        });

        let handle = order.handle(
            &SharedString::from(key.clone()),
            app.name.clone(),
            h_flex()
                .id(SharedString::from(format!("handle-{key}")))
                .debug_selector(|| format!("handle-{key}"))
                .flex_none()
                .gap_1()
                .items_center()
                .cursor(gpui::CursorStyle::OpenHand)
                .child(order.grip(&SharedString::from(key.clone()), cx))
                .child(icon)
                .child(name),
        );
        let (press_key, press_entity) = (key.clone(), cx.entity());
        let group = pressable_owner_group(
            div().id(SharedString::from(format!("row-{key}"))),
            logic::spoken_name(app),
            move |window, cx| {
                press_entity.update(cx, |this, cx| {
                    this.selected = Some(press_key.clone());
                    window.focus(&this.focus, cx);
                    cx.notify();
                });
            },
        );
        let row = tracking_press(group, cx)
            .flex()
            .h(px(row_height(layout)))
            .flex_none()
            .px_1()
            .rounded(px(tokens::RADIUS_CONTROL))
            .when(selected, |this| this.bg(theme.accent))
            .when(!controllable, |this| this.opacity(0.5))
            .relative();
        let buttons = h_flex()
            .debug_selector(|| format!("buttons-{key}"))
            .flex_none()
            .gap_1()
            .child(reset)
            .child(balance)
            .children(equalizer)
            .children(device)
            .children(playback)
            .child(mute);
        let row = match layout {
            RowLayout::Wide => row
                .flex_row()
                .items_center()
                .gap_1()
                .child(handle)
                .child(slider)
                .child(percent)
                .child(db)
                .child(buttons),
            RowLayout::Narrow => row
                .flex_col()
                .child(
                    h_flex()
                        .h(px(NARROW_LINE_HEIGHT))
                        .flex_none()
                        .gap_1()
                        .child(handle)
                        .child(slider)
                        .child(percent),
                )
                .child(
                    h_flex()
                        .h(px(BUTTON_LINE_HEIGHT))
                        // The list cuts what is below its last row.
                        .mt(px(-CHANGED_BAR_ROOM))
                        .flex_none()
                        .justify_between()
                        .gap(px(METER_BUTTONS_GAP))
                        .child(level_meter(
                            &meter_bars(
                                &self
                                    .spectrum
                                    .get(&key)
                                    .map(|bands| bands.shown)
                                    .unwrap_or_default(),
                            ),
                            theme.success,
                            theme.muted_foreground.opacity(0.35),
                        ))
                        .child(buttons),
                ),
        };
        row.children(order.drop_zones(&SharedString::from(key.clone()), cx))
    }
}

#[cfg(test)]
mod click_tests;
#[cfg(test)]
mod reveal_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Action, KeyContext, Keymap, Keystroke};

    fn winner(keys: &'static str) -> String {
        winner_in(CONTEXT, keys)
    }

    fn winner_in(context: &str, keys: &'static str) -> String {
        let keymap = Keymap::new(key_bindings());
        let stack = [
            KeyContext::parse("TrayPopover").unwrap(),
            KeyContext::parse(context).unwrap(),
        ];
        let (found, _) = keymap.bindings_for_input(&[Keystroke::parse(keys).unwrap()], &stack);
        found
            .first()
            .map(|binding| binding.action().name().to_string())
            .unwrap_or_default()
    }

    #[test]
    fn every_mixer_key_runs_its_action() {
        for (keys, action) in [
            ("up", SelectPrevious.name()),
            ("down", SelectNext.name()),
            ("left", VolumeDown.name()),
            ("right", VolumeUp.name()),
            ("shift-left", VolumeDownFine.name()),
            ("shift-right", VolumeUpFine.name()),
            ("m", ToggleMute.name()),
            ("r", ResetVolume.name()),
            ("backspace", ResetVolume.name()),
        ] {
            assert_eq!(winner(keys), action, "{keys}");
        }
    }

    #[test]
    fn in_strips_the_arrows_turn_and_the_other_keys_stay() {
        for (keys, action) in [
            ("left", SelectPrevious.name()),
            ("right", SelectNext.name()),
            ("up", VolumeUp.name()),
            ("down", VolumeDown.name()),
            ("shift-up", VolumeUpFine.name()),
            ("shift-down", VolumeDownFine.name()),
            ("m", ToggleMute.name()),
            ("r", ResetVolume.name()),
            ("backspace", ResetVolume.name()),
            ("alt-shift-up", MoveRowUp.name()),
            ("alt-shift-down", MoveRowDown.name()),
            ("alt-shift-left", MoveRowUp.name()),
            ("alt-shift-right", MoveRowDown.name()),
        ] {
            assert_eq!(winner_in(STRIPS_CONTEXT, keys), action, "{keys}");
        }
        assert_eq!(winner_in(STRIPS_CONTEXT, "shift-left"), "");
        assert_eq!(winner("shift-up"), "", "rows keep their keys");
        assert_eq!(winner("alt-shift-left"), "", "rows move up and down only");
    }

    #[test]
    fn other_keys_and_other_contexts_are_not_bound() {
        assert_eq!(
            winner(toolcrab_ui::primary!("1")),
            "",
            "⌘1–⌘9 stay clipboard-only"
        );
        assert_eq!(winner("escape"), "", "Esc is left to the popover");
        let keymap = Keymap::new(key_bindings());
        let elsewhere = [KeyContext::parse("ClipboardSection").unwrap()];
        let (found, _) = keymap.bindings_for_input(&[Keystroke::parse("m").unwrap()], &elsewhere);
        assert!(found.is_empty(), "M types in the clipboard search");
    }

    pub(super) const MUSIC: &str = "com.apple.Music";

    /// The model of a running service whose volumes file is `file`, with the master equalizer
    /// switched to `master_on` and the device controls to `controls`. It hears no change by
    /// itself (`refresh` it): the service's threads must not wake gpui's test scheduler, so the
    /// callback goes before they start.
    pub(super) fn running_model(
        name: &str,
        file: &str,
        master_on: bool,
        controls: bool,
        cx: &mut gpui::TestAppContext,
    ) -> (crate::tests::Setup, Entity<AudioModel>) {
        use crate::tests::{native_boost, saved_setup};
        let setup = saved_setup(name, file, native_boost());
        running_model_of(setup, master_on, controls, cx)
    }

    /// [`running_model`] of `setup`, which was not started yet.
    pub(super) fn running_model_of(
        mut setup: crate::tests::Setup,
        master_on: bool,
        controls: bool,
        cx: &mut gpui::TestAppContext,
    ) -> (crate::tests::Setup, Entity<AudioModel>) {
        use crate::tests::started;
        let model = cx.update(|cx| {
            gpui_component::init(cx);
            AudioModel::new(setup.handle.clone(), cx)
        });
        setup.handle.on_change(|| {});
        setup.handle.set_master_equalizer_on(master_on);
        setup.handle.set_device_controls_open(controls);
        started(&mut setup);
        model.update(cx, |model, cx| model.refresh(cx));
        (setup, model)
    }

    /// Draws the mixer `width` wide in `presentation` and as high as it asks for, and checks that
    /// its content fills that height exactly. Gives the height.
    fn drawn_height(
        model: &Entity<AudioModel>,
        presentation: Presentation,
        width: f32,
        line: bool,
        cx: &mut gpui::TestAppContext,
    ) -> f32 {
        let model = model.clone();
        let (view, cx) = cx.add_window_view(|window, cx| {
            MixerSection::new(model, width, presentation, window, cx)
        });
        let wanted = view.update(cx, |view, cx| {
            view.model.read(cx).wanted_height(width, presentation, cx)
        });
        for (short, scrolls) in [(0.0, false), (3.0, true)] {
            cx.simulate_resize(gpui::size(px(width), px(wanted - short)));
            for _ in 0..3 {
                cx.update(|window, cx| window.draw(cx).clear(cx));
                cx.run_until_parked();
            }
            let over = view.read_with(cx, |view, cx| {
                let scroll = if view.strips(cx) {
                    &view.page_scroll
                } else {
                    &view.scroll
                };
                f32::from(scroll.max_offset().y)
            });
            assert_eq!(over > 0.5, scrolls, "{width}, {short} short: {over} over");
        }
        let drawn = cx.debug_bounds("eq-processing-line");
        assert_eq!(drawn.is_some(), line);
        if let Some(bounds) = drawn {
            assert_eq!(f32::from(bounds.size.height), processing::LINE_HEIGHT);
        }
        // Every open window is drawn again at each change of the model.
        cx.update(|window, _| window.remove_window());
        wanted
    }

    #[gpui::test]
    fn the_mixer_is_as_high_as_it_asks_with_and_without_the_state_line(
        cx: &mut gpui::TestAppContext,
    ) {
        use toolcrab_platform::equalizer::EqPreset;
        let (setup, model) = running_model(
            "au-ui-state-line",
            r#"{"version":1,"apps":{}}"#,
            true,
            true,
            cx,
        );
        let handle = setup.handle.clone();
        let app_row = || ExtraRow::App(MUSIC.into(), AppExtra::Equalizer);
        let set = |open: ExtraRow, strip: &str, cx: &mut gpui::TestAppContext| {
            let strip = strip.to_string();
            model.update(cx, |model, cx| {
                model.extra_open = Some(open);
                model.set_strip_selected(Some(strip), cx);
                model.refresh(cx);
            });
        };
        let space = processing::LINE_HEIGHT + logic::ROW_PART_GAP;
        for (presentation, width) in [
            (Presentation::Popover, 308.0),
            (Presentation::Popover, 548.0),
            (Presentation::Window, 548.0),
        ] {
            handle.set_master_equalizer(EqPreset::Flat.into()).unwrap();
            handle.follow_master_equalizer(MUSIC).unwrap();
            set(app_row(), MUSIC, cx);
            let plain = drawn_height(&model, presentation, width, false, cx);

            handle.set_equalizer(MUSIC, EqPreset::Rock.into()).unwrap();
            set(app_row(), MUSIC, cx);
            let own = drawn_height(&model, presentation, width, true, cx);
            assert_eq!(own, plain + space, "{width}: its own curve");

            handle.follow_master_equalizer(MUSIC).unwrap();
            handle.set_master_equalizer(EqPreset::Rock.into()).unwrap();
            set(app_row(), MUSIC, cx);
            let follows = drawn_height(&model, presentation, width, true, cx);
            assert_eq!(follows, plain + space, "{width}: it follows");

            set(ExtraRow::MasterEqualizer, logic::SPEAKERS_STRIP, cx);
            let shaped = drawn_height(&model, presentation, width, true, cx);
            handle.set_master_equalizer(EqPreset::Flat.into()).unwrap();
            set(ExtraRow::MasterEqualizer, logic::SPEAKERS_STRIP, cx);
            let flat = drawn_height(&model, presentation, width, true, cx);
            assert_eq!(flat, shaped, "{width}: the master always has a line");

            handle.set_master_equalizer_on(false);
            set(ExtraRow::MasterEqualizer, logic::SPEAKERS_STRIP, cx);
            let strips = presentation == Presentation::Window;
            let off = drawn_height(&model, presentation, width, strips, cx);
            assert!(off < flat - space, "{width}: no master row while off");
            handle.set_master_equalizer_on(true);
        }
    }

    /// Where `ids` are drawn in the mixer `width` wide in `presentation`; `None`: not drawn.
    fn drawn_at(
        model: &Entity<AudioModel>,
        presentation: Presentation,
        width: f32,
        ids: &[&'static str],
        cx: &mut gpui::TestAppContext,
    ) -> Vec<Option<gpui::Bounds<gpui::Pixels>>> {
        let model = model.clone();
        let (_, cx) = cx.add_window_view(|window, cx| {
            MixerSection::new(model, width, presentation, window, cx)
        });
        cx.simulate_resize(gpui::size(px(width), px(1200.0)));
        for _ in 0..2 {
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
        let drawn = ids.iter().map(|id| cx.debug_bounds(id)).collect();
        cx.update(|window, _| window.remove_window());
        drawn
    }

    #[gpui::test]
    fn at_its_threshold_a_wide_row_keeps_the_least_slider_with_and_without_playback(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::tests::{native_boost, saved_setup};
        use toolcrab_platform::{Capability, Support};
        const SLIDER: &str = "mixer-control-com.apple.Music";
        const BUTTONS: &str = "buttons-com.apple.Music";
        for (index, (support, count, threshold)) in
            [(Support::Absent, 5, 508.0), (Support::Available, 6, 534.0)]
                .into_iter()
                .enumerate()
        {
            let capabilities = native_boost().with(Capability::PerAppPlayback, support);
            let file = r#"{"version":1,"apps":{}}"#;
            let setup = saved_setup(&format!("au-ui-slots-{index}"), file, capabilities);
            let (setup, model) = running_model_of(setup, true, true, cx);
            let slots = setup.handle.row_slots();
            assert_eq!(slots.count(), count);
            assert_eq!(logic::wide_row_min_width(slots), threshold);
            for (width, layout) in [
                (logic::tests::min_narrow_width(slots), RowLayout::Narrow),
                (threshold - 1.0, RowLayout::Narrow),
                (threshold, RowLayout::Wide),
                (threshold + 40.0, RowLayout::Wide),
            ] {
                let at = format!("{count} slots, {width} wide");
                let ids = [SLIDER, BUTTONS];
                let drawn = drawn_at(&model, Presentation::Popover, width, &ids, cx);
                let (slider, buttons) = (drawn[0].expect(&at), drawn[1].expect(&at));
                assert_eq!(f32::from(buttons.size.width), slots.width(), "{at}");
                assert_eq!(
                    f32::from(buttons.right()),
                    width - logic::ROW_PADDING,
                    "{at}"
                );
                match layout {
                    RowLayout::Wide => {
                        let least = logic::MIN_WIDE_SLIDER + width - threshold;
                        assert_eq!(f32::from(slider.size.width), least, "{at}");
                    }
                    RowLayout::Narrow => assert!(buttons.top() > slider.center().y, "{at}"),
                }
            }
        }
    }

    #[gpui::test]
    fn the_device_controls_follow_the_service_s_capabilities(cx: &mut gpui::TestAppContext) {
        use crate::tests::{give_mutes_and_desk, native_boost, plug_in_mic, saved_setup};
        use toolcrab_platform::{Capability, Support};
        for (name, support) in [
            ("au-ui-devices-absent", Support::Absent),
            ("au-ui-devices-offered", Support::Available),
        ] {
            let offered = support == Support::Available;
            let capabilities = native_boost()
                .with(Capability::InputLevel, support)
                .with(Capability::OutputChoice, support);
            let setup = saved_setup(name, r#"{"version":1,"apps":{}}"#, capabilities);
            give_mutes_and_desk(&setup);
            let (setup, model) = running_model_of(setup, true, true, cx);
            plug_in_mic(&setup);
            model.update(cx, |model, cx| model.refresh(cx));

            DEVICE_TEXTS.take();
            let ids = ["master-mic-mute", "master-listen"];
            let drawn = drawn_at(&model, Presentation::Popover, 548.0, &ids, cx);
            assert!(drawn[0].is_some(), "{name}: the microphone's row");
            assert_eq!(drawn[1].is_some(), offered, "{name}: the listen button");

            let shown = model.clone();
            let (_, cx) = cx.add_window_view(|_, cx| OutputWidget {
                _model: cx.observe(&shown, |_, _, cx| cx.notify()),
                model: shown,
                show_section: Rc::new(|_, _, _| true),
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.update(|window, _| window.remove_window());
            let texts = DEVICE_TEXTS.take();
            let handle = &setup.handle;
            let default = handle.default_device(AudioSide::Output);
            let current = logic::CurrentDevice::of(&default, &handle.outputs().0);
            for (id, tooltip) in [
                ("mixer-output", logic::output_tooltip(&current, offered)),
                (
                    "widget-output-device",
                    logic::output_widget_tooltip(&current, offered),
                ),
            ] {
                assert_eq!(texts[id].1, tooltip, "{name}: {id}");
            }
        }
    }

    #[gpui::test]
    fn a_quick_mute_button_tells_no_device_from_a_device_without_a_mute(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::tests::{drained, plug_in_mic, scene};
        use toolcrab_platform::{ControlState, DefaultDevice};
        let file = r#"{"version":1,"apps":{}}"#;
        let (setup, model) = running_model("au-ui-quick-none", file, true, true, cx);
        let sides = [AudioSide::Output, AudioSide::Input];
        let mut shown = |missing: [bool; 2]| {
            let handle = &setup.handle;
            assert_eq!(
                sides.map(|side| handle.default_device(side) == DefaultDevice::Missing),
                missing
            );
            assert_eq!(
                sides.map(|side| handle.device_mute(side)),
                [ControlState::Absent, ControlState::Absent]
            );
            MUTE_TOOLTIPS.take();
            for side in sides {
                let model = model.clone();
                let (_, cx) =
                    cx.add_window_view(|_, cx| QuickMuteButton::new(model.clone(), side, cx));
                cx.update(|window, cx| window.draw(cx).clear(cx));
                cx.update(|window, _| window.remove_window());
            }
            let texts = MUTE_TOOLTIPS.take();
            ["quick-output-mute", "quick-mic-mute"].map(|id| texts[id].clone())
        };
        let no_output_mute = "This output device has no mute control";
        let no_input_mute = "This input device has no mute control";
        assert_eq!(shown([false, true]), [no_output_mute, "No input"]);
        plug_in_mic(&setup);
        assert_eq!(shown([false, false]), [no_output_mute, no_input_mute]);
        setup.source.emit(scene(), None);
        drained(&setup);
        assert_eq!(shown([true, false]), ["No output", no_input_mute]);
    }

    #[gpui::test]
    fn a_problem_is_a_line_in_the_open_row_and_a_mark_on_the_closed_one(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::service::{Lost, ReplayProblem};
        use toolcrab_platform::{BoostProblem, TapError};
        let rock = r#"{"version":1,"apps":{},"master_equalizer":"rock"}"#;
        let (_setup, model) = running_model("au-ui-problem", rock, true, true, cx);
        let lost = |lost| {
            let why = BoostProblem::CaptureFailed;
            (None, Some(ReplayProblem { lost, why }))
        };
        let refused = TapError::Refused {
            step: "create the tap",
            status: 1,
        };
        let cases = [
            ((Some(TapError::ProcessesGone), None), 1),
            ((Some(refused), None), 3),
            (lost(Lost::Equalizer), 2),
            (lost(Lost::Boost), 2),
        ];
        for (presentation, width) in [
            (Presentation::Popover, 308.0),
            (Presentation::Popover, 332.0),
            (Presentation::Window, 408.0),
            (Presentation::Window, 800.0),
        ] {
            let ids = [
                "eq-problem",
                "eq-problem-text",
                "problem-com.apple.Music",
                if presentation == Presentation::Window {
                    "changed-panel-com.apple.Music"
                } else {
                    "processed-com.apple.Music"
                },
                "mixer-control-com.apple.Music",
            ];
            let set = |problem: (Option<TapError>, Option<ReplayProblem>),
                       open: bool,
                       cx: &mut gpui::TestAppContext| {
                model.update(cx, |model, cx| {
                    model.extra_open =
                        open.then(|| ExtraRow::App(MUSIC.into(), AppExtra::Equalizer));
                    model.set_strip_selected(open.then(|| MUSIC.into()), cx);
                    model.refresh(cx);
                    let mut apps = model.apps.iter_mut();
                    let app = apps.find(|app| app.name == "Music").unwrap();
                    (app.tap_error, app.boost_problem) = problem;
                });
            };
            let at = format!("{presentation:?} {width}");
            set((None, None), true, cx);
            let fine = drawn_height(&model, presentation, width, true, cx)
                - processing::line_space(Some(processing::Line::FollowsMaster));
            let bounds = drawn_at(&model, presentation, width, &ids, cx);
            let shown: Vec<bool> = bounds.iter().map(Option::is_some).collect();
            assert_eq!(
                shown,
                [false, false, false, true, true],
                "{at}: all is well"
            );
            let control = bounds[4];

            for (problem, least) in &cases {
                let at = format!("{at}: {problem:?}");
                set(problem.clone(), false, cx);
                let closed = drawn_at(&model, presentation, width, &ids, cx);
                let shown: Vec<bool> = closed.iter().map(Option::is_some).collect();
                assert_eq!(shown, [false, false, true, false, true], "{at}, closed");
                let notice = match problem.0 {
                    Some(TapError::Refused { .. }) => tokens::NOTICE_HEIGHT + tokens::GAP,
                    _ => 0.0,
                };
                let below =
                    |bounds: gpui::Bounds<gpui::Pixels>| bounds + gpui::point(px(0.0), px(notice));
                assert_eq!(
                    closed[4],
                    control.map(below),
                    "{at}: the mark moves no control"
                );
                if presentation == Presentation::Window {
                    let (mark, fader) = (closed[2].unwrap(), closed[4].unwrap());
                    let tick = fader.top() + px(logic::FADER_THUMB_ROOM - 1.0);
                    assert!(mark.bottom() + px(2.0) <= tick, "{at}: clear of the scale");
                    let name = fader.top() - px(logic::STRIP_GAP);
                    assert!(mark.top() >= name, "{at}: under the name");
                }

                set(problem.clone(), true, cx);
                let wanted = drawn_height(&model, presentation, width, false, cx);
                let bounds = drawn_at(&model, presentation, width, &ids, cx);
                assert!(bounds[2].is_some() && bounds[3].is_none(), "{at}, open");
                let (line, text) = (bounds[0].unwrap(), bounds[1].unwrap());
                let height = f32::from(line.size.height);
                assert_eq!(height, f32::from(text.size.height), "{at}: not clipped");
                assert_eq!(
                    wanted,
                    fine + notice + height + logic::ROW_PART_GAP,
                    "{at}: counted"
                );
                let lines = height / processing::LINE_TEXT_HEIGHT;
                if *least == 1 {
                    assert_eq!(lines, 1.0, "{at}");
                } else if width < 500.0 {
                    assert!(lines >= *least as f32, "{at}: {lines} lines");
                }
                assert!(line.right() <= px(width), "{at}: inside the section");
            }
        }
    }

    thread_local! {
        /// The names `named_slider` was called with.
        pub(super) static SLIDER_NAMES: std::cell::RefCell<Vec<String>> = const {
            std::cell::RefCell::new(Vec::new())
        };
        /// The words of each `changing_button` drawn last, by its id.
        pub(super) static BUTTON_WORDS: std::cell::RefCell<BTreeMap<String, String>> = const {
            std::cell::RefCell::new(BTreeMap::new())
        };
        /// Whether each `lit_while_open` or device button drawn last is lit, by its id.
        pub(super) static LIT_BUTTONS: std::cell::RefCell<BTreeMap<String, bool>> = const {
            std::cell::RefCell::new(BTreeMap::new())
        };
        /// The chips `eq_chip` was called with, and whether each is reported as pressed.
        pub(super) static PRESSED_CHIPS: std::cell::RefCell<Vec<(EqChip, bool)>> = const {
            std::cell::RefCell::new(Vec::new())
        };
        /// The label and the tooltip of each device picker and of the output widget drawn last, by
        /// its id.
        pub(super) static DEVICE_TEXTS: std::cell::RefCell<
            BTreeMap<&'static str, (String, String)>,
        > = const { std::cell::RefCell::new(BTreeMap::new()) };
        /// The tooltip of each device mute button drawn last, by its id.
        pub(super) static MUTE_TOOLTIPS: std::cell::RefCell<BTreeMap<String, String>> = const {
            std::cell::RefCell::new(BTreeMap::new())
        };
        /// The owners `owner_group` was called with.
        pub(super) static OWNERS: std::cell::RefCell<Vec<String>> = const {
            std::cell::RefCell::new(Vec::new())
        };
        /// What a screen reader's press on each `pressable_owner_group` does, by its owner.
        pub(super) static PRESSES: std::cell::RefCell<BTreeMap<String, Press>> = const {
            std::cell::RefCell::new(BTreeMap::new())
        };
    }

    type Press = Rc<dyn Fn(&mut Window, &mut App)>;

    #[gpui::test]
    fn every_volume_slider_drawn_has_its_owners_name(cx: &mut gpui::TestAppContext) {
        let file = r#"{"version":1,"apps":{}}"#;
        let (setup, model) = running_model("au-ui-names", file, true, true, cx);
        crate::tests::plug_in_mic(&setup);
        for (layout, width) in [
            (MixerLayout::Rows, 332.0),
            (MixerLayout::Rows, 800.0),
            (MixerLayout::Strips, 800.0),
        ] {
            let mut owners = model.update(cx, |model, cx| {
                model.layout = layout;
                model.refresh(cx);
                let apps = model.apps.iter().filter(|app| is_listed(app));
                apps.map(|app| format!("Volume of {}", app.name))
                    .collect::<BTreeSet<_>>()
            });
            assert!(owners.len() > 1 && owners.contains("Volume of Music"));
            owners.extend(["Master volume".into(), "Microphone volume".into()]);
            SLIDER_NAMES.take();
            drawn_at(&model, Presentation::Window, width, &[], cx);
            let named = BTreeSet::from_iter(SLIDER_NAMES.take());
            assert_eq!(named, owners, "{layout:?} {width}");
        }
    }

    #[gpui::test]
    fn a_balance_slider_is_named_after_its_owner_in_the_rows_and_the_strips_panel(
        cx: &mut gpui::TestAppContext,
    ) {
        let file = r#"{"version":1,"apps":{}}"#;
        let (_setup, model) = running_model("au-ui-balance-names", file, true, true, cx);
        model.update(cx, |model, _| model.output_balance = Some(0));
        let of_music = ExtraRow::App(MUSIC.into(), AppExtra::Balance);
        let cases = [
            (None, None, None),
            (Some(of_music), Some(MUSIC), Some("Balance of Music")),
            (
                Some(ExtraRow::DeviceBalance),
                Some(logic::SPEAKERS_STRIP),
                Some("Master balance"),
            ),
        ];
        for (layout, width) in [
            (MixerLayout::Rows, 332.0),
            (MixerLayout::Rows, 800.0),
            (MixerLayout::Strips, 800.0),
        ] {
            for (extra, strip, name) in &cases {
                model.update(cx, |model, cx| {
                    model.layout = layout;
                    model.extra_open = extra.clone();
                    model.set_strip_selected(strip.map(str::to_string), cx);
                });
                SLIDER_NAMES.take();
                drawn_at(&model, Presentation::Window, width, &[], cx);
                let mut named = BTreeSet::from_iter(SLIDER_NAMES.take());
                named.retain(|name| !name.contains("olume"));
                let wanted = name.iter().map(|name| name.to_string()).collect();
                assert_eq!(named, wanted, "{layout:?} {width} {extra:?}");
            }
        }
    }

    #[gpui::test]
    fn a_balance_rows_reset_is_pressed_only_while_the_balance_is_off_the_centre(
        cx: &mut gpui::TestAppContext,
    ) {
        /// What the service has, whatever the row shows: a reset asked for at the centre is seen
        /// too.
        const KEPT: i32 = 30;
        let file = r#"{"version":1,"apps":{}}"#;
        let (setup, model) = running_model("au-ui-balance-reset", file, true, true, cx);
        crate::tests::give_output_balance(&setup, KEPT);
        let of_music = ExtraRow::App(MUSIC.into(), AppExtra::Balance);
        let rows = [
            ("mixer-balance-row", ExtraRow::DeviceBalance),
            ("app-balance-row", of_music),
        ];
        for (row, open) in &rows {
            for (shown, pressed) in [
                (0, false),
                (-1, true),
                (1, true),
                (-40, true),
                (40, true),
                (-100, true),
                (100, true),
            ] {
                setup.handle.set_output_balance(KEPT).unwrap();
                setup.handle.set_balance(MUSIC, KEPT.into()).unwrap();
                model.update(cx, |model, cx| {
                    model.refresh(cx);
                    model.extra_open = Some(open.clone());
                    model.output_balance = Some(shown);
                    let music = |app: &&mut AudioApp| app.key().as_deref() == Some(MUSIC);
                    model.apps.iter_mut().find(music).unwrap().balance = shown;
                });
                let section = model.clone();
                let (_, cx) = cx.add_window_view(|window, cx| {
                    MixerSection::new(section, 548.0, Presentation::Popover, window, cx)
                });
                cx.simulate_resize(gpui::size(px(548.0), px(1200.0)));
                for _ in 0..2 {
                    cx.update(|window, cx| window.draw(cx).clear(cx));
                }
                let bounds = cx.debug_bounds(row).expect(row);
                let reset = gpui::point(bounds.right() - px(10.0), bounds.center().y);
                cx.simulate_click(reset, gpui::Modifiers::none());
                cx.update(|window, _| window.remove_window());

                let after = if pressed { 0 } else { KEPT };
                let wanted = match open {
                    ExtraRow::DeviceBalance => (Some(after), KEPT),
                    _ => (Some(KEPT), after),
                };
                let music = crate::tests::music(&setup).balance;
                let now = (setup.handle.output_balance(), music);
                assert_eq!(now, wanted, "{row} at {shown}: (device, Music)");
            }
        }
    }

    /// What a screen reader gets of `element` itself.
    pub(super) fn node_of(element: &gpui::Stateful<gpui::Div>) -> gpui::accesskit::Node {
        use gpui::Element as _;
        let mut node = gpui::accesskit::Node::new(element.a11y_role().expect("a role"));
        element.write_a11y_info(&mut node);
        node
    }

    #[gpui::test]
    fn every_row_strip_and_panel_is_a_group_named_after_its_owner(cx: &mut gpui::TestAppContext) {
        let file = r#"{"version":1,"apps":{}}"#;
        let (setup, model) = running_model("au-ui-owners", file, true, true, cx);
        crate::tests::plug_in_mic(&setup);
        let of_music = ExtraRow::App(MUSIC.into(), AppExtra::Balance);
        let cases = [
            (None, None, None),
            (Some(of_music), Some(MUSIC), Some("com.apple.Music")),
            (
                Some(ExtraRow::DeviceBalance),
                Some(logic::SPEAKERS_STRIP),
                Some("Speakers"),
            ),
        ];
        for (layout, width) in [
            (MixerLayout::Rows, 332.0),
            (MixerLayout::Rows, 800.0),
            (MixerLayout::Strips, 800.0),
        ] {
            for (extra, strip, twice) in &cases {
                let mut owners = model.update(cx, |model, cx| {
                    model.layout = layout;
                    model.extra_open = extra.clone();
                    model.set_strip_selected(strip.map(str::to_string), cx);
                    model.refresh(cx);
                    model.output_balance = Some(0);
                    let mut apps = model.apps.iter_mut();
                    apps.find(|app| app.name == "Music").unwrap().name = " ".into();
                    let apps = model.apps.iter().filter(|app| is_listed(app));
                    apps.map(logic::spoken_name).collect::<Vec<_>>()
                });
                assert!(owners.len() > 1 && owners.contains(&MUSIC.to_string()));
                owners.extend(["Speakers".into(), "Microphone".into()]);
                owners.extend(twice.map(str::to_string));
                owners.sort();
                let model = model.clone();
                let (_, cx) = cx.add_window_view(|window, cx| {
                    MixerSection::new(model, width, Presentation::Window, window, cx)
                });
                cx.simulate_resize(gpui::size(px(width), px(1200.0)));
                OWNERS.take();
                cx.update(|window, cx| window.draw(cx).clear(cx));
                let mut named = OWNERS.take();
                named.sort();
                cx.update(|window, _| window.remove_window());
                assert_eq!(named, owners, "{layout:?} {width} {extra:?}");
            }
        }
    }

    #[gpui::test]
    fn a_group_has_its_owners_name_and_its_own_answer_to_a_press(cx: &mut gpui::TestAppContext) {
        use gpui::accesskit::Action;
        let plain = node_of(&owner_group(div().id("row"), "Tom & \"Jerry\"".into()));
        assert_eq!(plain.role(), Role::Group);
        assert_eq!(plain.label(), Some("Tom & \"Jerry\""));
        assert!(!plain.supports_action(Action::Click), "nothing to press");
        let pressable = pressable_owner_group(div().id("row"), "Music".into(), |_, _| {});
        let pressable = node_of(&pressable);
        assert_eq!(pressable.role(), Role::Group);
        assert_eq!(pressable.label(), Some("Music"));
        assert!(pressable.supports_action(Action::Click));

        let file = r#"{"version":1,"apps":{}}"#;
        let (_setup, model) = running_model("au-ui-press", file, true, true, cx);
        for (layout, selects) in [(MixerLayout::Rows, true), (MixerLayout::Strips, false)] {
            let volumes = |model: &AudioModel| {
                let apps = model.apps.iter();
                apps.map(|app| (row_key(app), app.volume))
                    .collect::<Vec<_>>()
            };
            let before = model.update(cx, |model, _| {
                model.layout = layout;
                volumes(model)
            });
            PRESSES.take();
            let shown = model.clone();
            let (section, cx) = cx.add_window_view(|window, cx| {
                MixerSection::new(shown, 800.0, Presentation::Window, window, cx)
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let press = PRESSES.take().remove("Music").expect("Music's group");
            cx.update(|window, cx| {
                window.blur(cx);
                press(window, cx);
                let section = section.read(cx);
                assert!(section.focus.is_focused(window), "{layout:?}: the keys");
                assert_eq!(section.selected.as_deref(), selects.then_some(MUSIC));
                assert_eq!(volumes(model.read(cx)), before, "{layout:?}");
                window.remove_window();
            });
        }
    }

    #[gpui::test]
    fn the_equalizer_block_is_a_group_named_after_its_owner(cx: &mut gpui::TestAppContext) {
        let file = r#"{"version":1,"apps":{}}"#;
        let (_setup, model) = running_model("au-ui-eq-names", file, true, true, cx);
        let shown = model.clone();
        let (section, cx) = cx.add_window_view(|window, cx| {
            MixerSection::new(shown, 800.0, Presentation::Window, window, cx)
        });
        let mut name = |target: EqTarget| {
            section.update(cx, |section, cx| {
                let block = section.equalizer_block(&target, 800.0, cx)?;
                let node = node_of(&block);
                assert_eq!(node.role(), Role::Group);
                node.label().map(str::to_string)
            })
        };
        let of = |key: &str| EqTarget::App(key.into());
        assert_eq!(name(of(MUSIC)).as_deref(), Some("Equalizer of Music"));
        assert_eq!(
            name(EqTarget::of_strip(MUSIC)).as_deref(),
            Some("Equalizer of Music"),
            "the strips' panel"
        );
        for master in [EqTarget::Master, EqTarget::of_strip(logic::SPEAKERS_STRIP)] {
            assert_eq!(name(master).as_deref(), Some("Master equalizer"));
        }
        assert_eq!(name(of("com.example.gone")), None, "no such row");
        model.update(cx, |model, _| {
            let mut apps = model.apps.iter_mut();
            let app = apps.find(|app| app.name == "Music").unwrap();
            app.name = "Tom & \"Jerry\"".into();
        });
        let mut name = |target: EqTarget| {
            section.update(cx, |section, cx| {
                let block = section.equalizer_block(&target, 800.0, cx)?;
                node_of(&block).label().map(str::to_string)
            })
        };
        assert_eq!(
            name(of(MUSIC)).as_deref(),
            Some("Equalizer of Tom & \"Jerry\"")
        );
    }

    #[gpui::test]
    fn only_the_chip_that_plays_is_reported_as_pressed(cx: &mut gpui::TestAppContext) {
        use crate::service::EqChoice;
        use toolcrab_platform::equalizer::EqPreset;
        let rock = r#"{"version":1,"apps":{},"master_equalizer":"rock"}"#;
        let (setup, model) = running_model("au-ui-chips", rock, true, true, cx);
        let handle = setup.handle.clone();
        let vocal = EqChoice::Preset(EqPreset::Vocal);
        let custom = EqChip::Choice(EqChoice::Custom);
        for (own, wanted) in [
            (None, EqChip::Default),
            (Some(vocal), EqChip::Choice(vocal)),
            (Some(EqChoice::Custom), custom),
            (Some(EqChoice::Points), custom),
        ] {
            match own {
                Some(choice) => handle.set_equalizer(MUSIC, choice).unwrap(),
                None => handle.follow_master_equalizer(MUSIC).unwrap(),
            }
            model.update(cx, |model, cx| {
                model.extra_open = Some(ExtraRow::App(MUSIC.into(), AppExtra::Equalizer));
                model.set_strip_selected(Some(MUSIC.into()), cx);
                model.refresh(cx);
            });
            for presentation in [Presentation::Popover, Presentation::Window] {
                PRESSED_CHIPS.take();
                drawn_at(&model, presentation, 548.0, &[], cx);
                let reported = PRESSED_CHIPS.take();
                let cells = logic::app_eq_cells(0) - 2;
                assert!(reported.len() >= cells, "{presentation:?} {own:?}");
                for row in reported.chunks(cells) {
                    let pressed = row.iter().filter(|(_, on)| *on);
                    let pressed: Vec<_> = pressed.map(|(chip, _)| *chip).collect();
                    assert_eq!(pressed, [wanted], "{presentation:?} {own:?}");
                }
            }
        }
    }

    #[gpui::test]
    fn only_the_users_preset_that_plays_is_reported_as_pressed(cx: &mut gpui::TestAppContext) {
        use crate::service::{EqChoice, PresetSource, SavedCurve};
        let file = r#"{"version":1,"apps":{}}"#;
        let (setup, model) = running_model("au-ui-saved-chips", file, true, true, cx);
        let handle = setup.handle.clone();
        let save = |name, db| {
            let source = PresetSource::Curve(SavedCurve::Bands([db; BANDS]));
            handle.save_preset(name, source, &[]).unwrap()
        };
        let (night, day) = (save("Night", 3), save("Day", 3));
        for (choice, wanted) in [
            (night.saved().into(), "saved-1"),
            (day.saved().into(), "saved-2"),
            (EqChoice::Custom, "custom"),
        ] {
            handle.set_equalizer(MUSIC, choice).unwrap();
            model.update(cx, |model, cx| {
                model.extra_open = Some(ExtraRow::App(MUSIC.into(), AppExtra::Equalizer));
                model.set_strip_selected(Some(MUSIC.into()), cx);
                model.refresh(cx);
            });
            for presentation in [Presentation::Popover, Presentation::Window] {
                PRESSED_CHIPS.take();
                drawn_at(&model, presentation, 548.0, &[], cx);
                let reported = PRESSED_CHIPS.take();
                let chips = logic::app_eq_cells(2) - 3;
                assert!(reported.len() >= chips, "{presentation:?} {wanted}");
                for row in reported.chunks(chips) {
                    let pressed = row.iter().filter(|(_, on)| *on);
                    let pressed: Vec<_> = pressed.map(|(chip, _)| chip.id()).collect();
                    assert_eq!(pressed, [wanted], "{presentation:?}");
                }
            }
        }
    }

    #[gpui::test]
    fn the_mixer_is_as_high_as_it_asks_with_the_users_presets(cx: &mut gpui::TestAppContext) {
        use crate::service::{MAX_PRESETS, PresetSource, SavedCurve};
        let file = r#"{"version":1,"apps":{}}"#;
        let (setup, model) = running_model("au-ui-saved-high", file, true, true, cx);
        let app = ExtraRow::App(MUSIC.into(), AppExtra::Equalizer);
        let cases = [
            (
                Presentation::Popover,
                MixerLayout::Rows,
                308.0,
                [1.0, 5.0],
                [1.0, 4.0],
            ),
            (
                Presentation::Popover,
                MixerLayout::Rows,
                548.0,
                [0.0, 2.0],
                [0.0, 2.0],
            ),
            (
                Presentation::Window,
                MixerLayout::Rows,
                548.0,
                [0.0, 2.0],
                [0.0, 2.0],
            ),
            (
                Presentation::Window,
                MixerLayout::Strips,
                548.0,
                [0.0, 2.0],
                [0.0, 2.0],
            ),
            (
                Presentation::Window,
                MixerLayout::Strips,
                1200.0,
                [0.0, 2.0],
                [0.0, 2.0],
            ),
        ];
        let mut without = Vec::new();
        for (step, count) in [0, 1, MAX_PRESETS].into_iter().enumerate() {
            while setup.handle.presets().list().len() < count {
                let name = format!("P{}", setup.handle.presets().list().len());
                let source = PresetSource::Curve(SavedCurve::Bands([3; BANDS]));
                setup.handle.save_preset(&name, source, &[]).unwrap();
            }
            let mut heights = Vec::new();
            for (presentation, layout, width, of_app, of_master) in cases {
                for (open, strip, added) in [
                    (app.clone(), MUSIC, of_app),
                    (ExtraRow::MasterEqualizer, logic::SPEAKERS_STRIP, of_master),
                ] {
                    for asked in EqMode::ALL {
                        let master = open == ExtraRow::MasterEqualizer;
                        model.update(cx, |model, cx| {
                            model.layout = layout;
                            model.extra_open = Some(open.clone());
                            let view = EqView {
                                asked,
                                ..Default::default()
                            };
                            model.eq_views.insert(EqTarget::of_strip(strip), view);
                            model.set_strip_selected(Some(strip.into()), cx);
                            model.refresh(cx);
                        });
                        let height = drawn_height(&model, presentation, width, master, cx);
                        let added = if step == 0 { 0.0 } else { added[step - 1] };
                        heights.push((height, added));
                    }
                }
            }
            if step == 0 {
                without = heights.iter().map(|(height, _)| *height).collect();
            }
            for (at, ((height, lines), before)) in heights.iter().zip(&without).enumerate() {
                let line = BALANCE_ROW_HEIGHT + logic::ROW_PART_GAP;
                assert_eq!(height - before, lines * line, "{count} presets, case {at}");
            }
        }
    }

    #[gpui::test]
    fn each_state_line_is_a_status_named_by_its_words_alone(cx: &mut gpui::TestAppContext) {
        use processing::Line;
        cx.update(gpui_component::init);
        let mut names = BTreeSet::new();
        for line in [
            Line::MasterOff,
            Line::MasterFlat,
            Line::MasterPlays { apps: 2 },
            Line::OwnCurve,
            Line::FollowsMaster,
            Line::LeftOut,
        ] {
            let node = node_of(&processing_note(line));
            assert_eq!(node.role(), Role::Status, "{line:?}");
            assert_eq!(node.label(), Some(line.text().as_str()), "{line:?}");
            names.insert(line.text());
        }
        assert_eq!(names.len(), 6, "each says something else");
    }

    #[gpui::test]
    fn only_the_line_of_a_flat_master_is_quiet(cx: &mut gpui::TestAppContext) {
        use processing::Line;
        let file = r#"{"version":1,"apps":{}}"#;
        let (_setup, model) = running_model("au-ui-line-colour", file, true, true, cx);
        let (section, cx) = cx.add_window_view(|window, cx| {
            MixerSection::new(model, 548.0, Presentation::Window, window, cx)
        });
        section.update(cx, |section, cx| {
            let (quiet, plain) = (cx.theme().muted_foreground, cx.theme().foreground);
            assert_ne!(quiet, plain);
            for (line, wanted) in [
                (Line::MasterFlat, quiet),
                (Line::MasterOff, plain),
                (Line::MasterPlays { apps: 1 }, plain),
                (Line::FollowsMaster, plain),
            ] {
                let mut drawn = section.render_processing_line(line, cx);
                assert_eq!(drawn.style().text.color, Some(wanted), "{line:?}");
            }
        });
    }

    #[gpui::test]
    fn the_problem_line_is_a_status_named_by_its_text(cx: &mut gpui::TestAppContext) {
        use crate::service::{Lost, ReplayProblem};
        use toolcrab_platform::{BoostProblem, TapError};
        let file = r#"{"version":1,"apps":{}}"#;
        let (_setup, model) = running_model("au-ui-problem-names", file, true, true, cx);
        let app = model.read_with(cx, |model, _| {
            let mut apps = model.apps.iter();
            apps.find(|app| app.name == "Music").unwrap().clone()
        });
        let (step, status) = ("create the tap", -50);
        let taps = [
            TapError::ProcessesGone,
            TapError::NoOutputDevice,
            TapError::NoMicrophoneAccess,
            TapError::MicrophoneAccessPending,
            TapError::Refused { step, status },
            TapError::Failed { step, status },
        ];
        let failed = taps.map(|error| (Some(error), None));
        let unheard = [Lost::Boost, Lost::Equalizer].into_iter().flat_map(|lost| {
            [
                BoostProblem::Helper,
                BoostProblem::SeveralDevices,
                BoostProblem::StartedToolcrab,
                BoostProblem::CaptureFailed,
            ]
            .map(|why| (None, Some(ReplayProblem { lost, why })))
        });
        let mut names = BTreeSet::new();
        for (tap_error, boost_problem) in failed.into_iter().chain(unheard) {
            let app = AudioApp {
                tap_error,
                boost_problem,
                ..app.clone()
            };
            let reason = logic::reason_label(&app).expect("a reason");
            let text = logic::problem_label(&app).expect("a visible line");
            assert_eq!(text, reason);
            let node = cx.update(|cx| node_of(&render_problem(text, cx)));
            assert_eq!(node.role(), Role::Status);
            assert_eq!(node.label(), Some(reason.as_str()));
            names.insert(reason);
        }
        assert_eq!(names.len(), 13, "both microphone errors read the same");
    }

    struct ProblemLine(String, f32);

    impl Render for ProblemLine {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .w(px(self.1))
                .px_1()
                .child(render_problem(self.0.clone(), cx))
        }
    }

    #[gpui::test]
    fn every_problem_is_drawn_whole_in_every_language_at_the_narrowest_widths(
        cx: &mut gpui::TestAppContext,
    ) {
        use toolcrab_ui::i18n::{LANGUAGES, text_in};
        cx.update(gpui_component::init);
        let kinds = ["helper", "devices", "toolcrab", "capture"];
        let lost = ["boost", "equalizer"]
            .iter()
            .flat_map(|lost| kinds.map(|kind| format!("audio.reason.{lost}.{kind}")));
        let tap = ["refused", "failed"].map(|kind| format!("audio.reason.{kind}"));
        let keys: Vec<String> = lost.chain(tap).collect();
        for width in [308.0, 332.0, 408.0] {
            let mut most = 0.0_f32;
            for (language, key) in LANGUAGES
                .iter()
                .flat_map(|language| keys.iter().map(move |key| (language, key)))
            {
                let args: [(&str, &dyn std::fmt::Display); 1] = [("percent", &"100 %")];
                let words = text_in(language.code, key, &args);
                let line = ProblemLine(words.clone(), width);
                let (_, cx) = cx.add_window_view(|_, _| line);
                cx.update(|window, cx| window.draw(cx).clear(cx));
                let measured = cx.update(|_, cx| problem_height(&words, width, cx));
                let line = cx.debug_bounds("eq-problem").unwrap();
                let text = cx.debug_bounds("eq-problem-text").unwrap();
                let at = format!("{} {key} at {width}", language.code);
                assert_eq!(line.size.height, text.size.height, "{at}");
                assert_eq!(f32::from(line.size.height), measured, "{at}");
                most = most.max(line.size.height.into());
                cx.update(|window, _| window.remove_window());
            }
            assert!(
                most >= 3.0 * processing::LINE_TEXT_HEIGHT,
                "{width}: {most}"
            );
        }
    }

    #[gpui::test]
    fn open_master_opens_the_device_controls_or_selects_the_speakers(
        cx: &mut gpui::TestAppContext,
    ) {
        let rock = r#"{"version":1,"apps":{},"master_equalizer":"rock"}"#;
        let (setup, model) = running_model("au-ui-open-master", rock, true, false, cx);
        let handle = setup.handle.clone();
        for presentation in [Presentation::Popover, Presentation::Window] {
            model.update(cx, |model, cx| {
                model.extra_open = Some(ExtraRow::App(MUSIC.into(), AppExtra::Equalizer));
                model.set_strip_selected(Some(MUSIC.into()), cx);
            });
            let model = model.clone();
            let (view, cx) = cx.add_window_view(|window, cx| {
                MixerSection::new(model, 548.0, presentation, window, cx)
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            view.update(cx, |view, cx| {
                assert_eq!(view.eq_target(cx), Some(EqTarget::App(MUSIC.into())));
                view.open_master(cx);
                assert_eq!(view.eq_target(cx), Some(EqTarget::Master));
            });
        }
        assert!(handle.device_controls_open(), "the rows need them");
    }

    /// Presses Tab once and gives the control that has the focus then.
    fn tabbed(cx: &mut gpui::VisualTestContext) -> gpui::FocusHandle {
        cx.simulate_keystrokes("tab");
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            window.focused(cx).expect("Tab moves the focus")
        })
    }

    #[gpui::test]
    fn open_master_is_pressed_by_mouse_and_by_tab_with_enter_or_space(
        cx: &mut gpui::TestAppContext,
    ) {
        use toolcrab_platform::equalizer::EqPreset;
        let rock = r#"{"version":1,"apps":{},"master_equalizer":"rock"}"#;
        let (setup, model) = running_model("au-ui-press-master", rock, true, false, cx);
        cx.update(super::init);
        let handle = setup.handle.clone();
        for presentation in [Presentation::Popover, Presentation::Window] {
            for key in [None, Some("enter"), Some("space")] {
                handle.set_device_controls_open(false);
                handle.set_equalizer(MUSIC, EqPreset::Rock.into()).unwrap();
                model.update(cx, |model, cx| {
                    model.extra_open = Some(ExtraRow::App(MUSIC.into(), AppExtra::Equalizer));
                    model.set_strip_selected(Some(MUSIC.into()), cx);
                    model.refresh(cx);
                });
                let mut section = None;
                let (_, cx) = cx.add_window_view(|window, cx| {
                    let view = cx.new(|cx| {
                        MixerSection::new(model.clone(), 548.0, presentation, window, cx)
                    });
                    section = Some(view.clone());
                    gpui_component::Root::new(view, window, cx)
                });
                let section = section.unwrap();
                cx.simulate_resize(gpui::size(px(548.0), px(900.0)));
                let focus = section.read_with(cx, |section, _| section.focus.clone());
                cx.update(|window, cx| focus.focus(window, cx));

                let mut others = Vec::new();
                loop {
                    let stop = tabbed(cx);
                    if others.contains(&stop) {
                        break;
                    }
                    others.push(stop);
                }
                assert!(others.len() > 5, "{} stops", others.len());

                handle.follow_master_equalizer(MUSIC).unwrap();
                model.update(cx, |model, cx| model.refresh(cx));
                cx.update(|window, cx| {
                    focus.focus(window, cx);
                    window.draw(cx).clear(cx);
                });
                let app = Some(EqTarget::App(MUSIC.into()));
                if let Some(key) = key {
                    let found = (0..=others.len()).any(|_| !others.contains(&tabbed(cx)));
                    assert!(found, "{presentation:?}: no Tab stop");
                    let target = section.read_with(cx, |section, cx| section.eq_target(cx));
                    assert_eq!(target, app, "the focus alone opens nothing");
                    let keystroke = Keystroke::parse(key).unwrap();
                    cx.simulate_event(gpui::KeyDownEvent {
                        keystroke: keystroke.clone(),
                        is_held: false,
                        prefer_character_input: false,
                    });
                    cx.simulate_event(gpui::KeyUpEvent { keystroke });
                } else {
                    let line = cx.debug_bounds("eq-processing-line").unwrap();
                    cx.simulate_click(line.center(), gpui::Modifiers::none());
                    let target = section.read_with(cx, |section, cx| section.eq_target(cx));
                    assert_eq!(target, app);
                    let button = gpui::point(line.right() - px(10.0), line.center().y);
                    cx.simulate_click(button, gpui::Modifiers::none());
                }
                let target = section.read_with(cx, |section, cx| section.eq_target(cx));
                assert_eq!(target, Some(EqTarget::Master), "{presentation:?}, {key:?}");
                let at = format!("{presentation:?}, {key:?}");
                cx.update(|window, cx| window.draw(cx).clear(cx));
                let state = |cx: &mut gpui::VisualTestContext| {
                    let strip = model.read_with(cx, |model, _| model.strip_selected.clone());
                    (crate::tests::music(&setup).muted, strip)
                };
                let (change, back) = match presentation {
                    Presentation::Window => ("right", "left"),
                    _ => ("m", "m"),
                };
                section.update(cx, |section, _| section.selected = Some(MUSIC.into()));
                cx.background_executor.advance_clock(FOCUS_GUARD);
                let before = state(cx);
                cx.simulate_keystrokes(change);
                assert_ne!(state(cx), before, "{at}: the mixer's keys work");
                cx.simulate_keystrokes(back);
                assert_eq!(state(cx), before, "{at}");
                cx.update(|window, _| window.remove_window());
            }
        }
    }

    #[gpui::test]
    fn a_click_on_open_master_takes_the_focus_only_from_inside_the_mixer(
        cx: &mut gpui::TestAppContext,
    ) {
        let rock = r#"{"version":1,"apps":{},"master_equalizer":"rock"}"#;
        let (_setup, model) = running_model("au-ui-click-master", rock, true, false, cx);
        for presentation in [Presentation::Popover, Presentation::Window] {
            for inside in [true, false] {
                model.update(cx, |model, cx| {
                    model.extra_open = Some(ExtraRow::App(MUSIC.into(), AppExtra::Equalizer));
                    model.set_strip_selected(Some(MUSIC.into()), cx);
                });
                let shown = model.clone();
                let (section, cx) = cx.add_window_view(|window, cx| {
                    MixerSection::new(shown, 548.0, presentation, window, cx)
                });
                cx.simulate_resize(gpui::size(px(548.0), px(900.0)));
                let focus = section.read_with(cx, |section, _| section.focus.clone());
                cx.update(|window, cx| {
                    window.draw(cx).clear(cx);
                    if inside {
                        focus.focus(window, cx);
                        window.draw(cx).clear(cx);
                        window.focus_prev(cx);
                        window.draw(cx).clear(cx);
                        assert!(!focus.is_focused(window));
                    }
                    assert_eq!(focus.contains_focused(window, cx), inside);
                });
                let button = cx.debug_bounds("eq-open-master").expect("the button");
                cx.simulate_click(button.center(), gpui::Modifiers::none());
                let at = format!("{presentation:?}, inside: {inside}");
                let target = section.read_with(cx, |section, cx| section.eq_target(cx));
                assert_eq!(target, Some(EqTarget::Master), "{at}");
                let focused = cx.update(|window, _| focus.is_focused(window));
                assert_eq!(focused, inside, "{at}");
                cx.update(|window, _| window.remove_window());
            }
        }
    }

    #[gpui::test]
    fn the_panel_is_about_the_selected_app_whatever_app_comes_first(cx: &mut gpui::TestAppContext) {
        let file = r#"{"version":1,"apps":{}}"#;
        let (_setup, model) = running_model("au-ui-panel-subject", file, false, true, cx);
        model.update(cx, |model, cx| {
            model.apps.sort_by_key(|app| app.controllable);
            assert!(is_listed(&model.apps[0]) && !model.apps[0].controllable);
            let order: Vec<String> = model.apps.iter().map(row_key).collect();
            model.set_strip_selected(Some(MUSIC.into()), cx);
            let subject = model.panel_subject(&order);
            assert!(
                matches!(subject, Some(PanelSubject::App { balance: true, .. })),
                "{subject:?}"
            );
        });
    }

    #[derive(Default)]
    struct SettingsAsked(Vec<&'static str>);

    impl gpui::Global for SettingsAsked {}

    #[gpui::test]
    fn the_speakers_panel_points_to_the_setting_only_while_the_master_is_off(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::tests::{native_boost, saved_setup};
        use toolcrab_platform::{Capability, Support};
        const BUTTON: &str = "eq-open-settings";
        cx.update(|cx| {
            cx.set_global(SettingsAsked::default());
            cx.set_global(toolcrab_ui::host::Host {
                show_settings: |page, cx| cx.global_mut::<SettingsAsked>().0.push(page),
                ..toolcrab_ui::testing::quiet_host()
            });
        });
        let file = r#"{"version":1,"apps":{}}"#;
        for (name, support) in [
            ("au-ui-master-off", Support::Available),
            ("au-ui-master-none", Support::Absent),
        ] {
            let offered = support == Support::Available;
            let capabilities = native_boost().with(Capability::AppEqualizer, support);
            let (setup, model) =
                running_model_of(saved_setup(name, file, capabilities), false, true, cx);
            model.update(cx, |model, cx| {
                model.set_strip_selected(Some(logic::SPEAKERS_STRIP.into()), cx);
            });
            let mut section = None;
            let (_, cx) = cx.add_window_view(|window, cx| {
                let view = cx.new(|cx| {
                    MixerSection::new(model.clone(), 548.0, Presentation::Window, window, cx)
                });
                section = Some(view.clone());
                gpui_component::Root::new(view, window, cx)
            });
            cx.simulate_resize(gpui::size(px(548.0), px(900.0)));
            let focus = section
                .unwrap()
                .read_with(cx, |section, _| section.focus.clone());
            let stops = |cx: &mut gpui::VisualTestContext| {
                cx.update(|window, cx| focus.focus(window, cx));
                let mut stops = Vec::new();
                loop {
                    let stop = tabbed(cx);
                    if stops.contains(&stop) {
                        return stops;
                    }
                    stops.push(stop);
                }
            };
            let mut others = Vec::new();
            for on in [false, true, false] {
                setup.handle.set_master_equalizer_on(on);
                model.update(cx, |model, cx| model.refresh(cx));
                cx.run_until_parked();
                cx.update(|window, cx| window.draw(cx).clear(cx));
                let shown = offered && !on;
                let at = format!("offered {offered}, on {on}");
                assert_eq!(cx.debug_bounds(BUTTON).is_some(), shown, "{at}");
                let line = cx.debug_bounds("eq-processing-line");
                assert_eq!(line.is_some(), offered, "{at}");
                let note = cx.debug_bounds("eq-processing-note");
                assert_eq!(note.is_some(), offered, "{at}");
                if let (Some(note), Some(button)) = (note, cx.debug_bounds(BUTTON)) {
                    assert!(
                        note.right() <= button.left(),
                        "{at}: the button is not in it"
                    );
                }
                if on {
                    others = stops(cx);
                }
            }
            if !offered {
                assert_eq!(stops(cx), others, "no stop for a setting that is not here");
                cx.update(|window, _| window.remove_window());
                continue;
            }

            let asked = |cx: &mut gpui::VisualTestContext| {
                cx.run_until_parked();
                cx.update(|_, cx| std::mem::take(&mut cx.global_mut::<SettingsAsked>().0))
            };
            let line = cx.debug_bounds("eq-processing-line").unwrap();
            let button = cx.debug_bounds(BUTTON).unwrap();
            assert_eq!(button.right(), line.right() - px(4.0), "at the line's end");
            cx.simulate_click(line.center(), gpui::Modifiers::none());
            assert!(asked(cx).is_empty(), "the text is not a button");
            cx.simulate_click(button.center(), gpui::Modifiers::none());
            assert_eq!(asked(cx), [contract::ID], "a click");
            for click_count in [2, 3] {
                click_tests::click_at(button.center(), click_count, cx);
                assert!(asked(cx).is_empty(), "{click_count}");
            }
            for key in ["enter", "space"] {
                let stop = stops(cx).pop().unwrap();
                assert!(!others.contains(&stop), "{key}: no Tab stop");
                cx.update(|window, cx| {
                    stop.focus(window, cx);
                    window.draw(cx).clear(cx);
                });
                assert!(asked(cx).is_empty(), "the focus alone opens nothing");
                let keystroke = Keystroke::parse(key).unwrap();
                cx.simulate_event(gpui::KeyDownEvent {
                    keystroke: keystroke.clone(),
                    is_held: false,
                    prefer_character_input: false,
                });
                cx.simulate_event(gpui::KeyUpEvent { keystroke });
                assert_eq!(asked(cx), [contract::ID], "{key}");
            }
            cx.update(|window, _| window.remove_window());
        }
    }

    #[gpui::test]
    fn the_bar_shows_under_the_button_of_what_an_equalizer_shapes_and_moves_no_button(
        cx: &mut gpui::TestAppContext,
    ) {
        use toolcrab_platform::equalizer::EqPreset;
        const BROWSER: &str = "com.example.Browser";
        const WORDS: &str = "\nAn equalizer changes this sound";
        const FLAT: EqPreset = EqPreset::Flat;
        const ROCK: EqPreset = EqPreset::Rock;
        let rock = r#"{"version":1,"apps":{},"master_equalizer":"rock"}"#;
        let points = r#"{"version":1,"apps":{},"master_equalizer":"points","master_equalizer_points":[{"hz":100,"db":3,"q":1,"kind":"peak"}]}"#;
        for (name, file) in [("au-ui-eq-bar", rock), ("au-ui-eq-bar-points", points)] {
            let (setup, model) = running_model(name, file, false, true, cx);
            let handle = setup.handle.clone();
            let order = ["us.zoom.xos", MUSIC, BROWSER].map(str::to_string).to_vec();
            model.update(cx, |model, cx| model.set_manual_order(order, cx));
            // The master (`None`: as in the file) and whether it is on, Music's own choice, and
            // the bars: speakers, Music, the browser. The last ones change the saved choices.
            let cases = [
                (None, false, None, [false, false, false]),
                (None, true, None, [true, true, true]),
                (None, false, Some(ROCK), [false, true, false]),
                (None, true, Some(ROCK), [true, true, true]),
                (None, true, Some(FLAT), [true, false, true]),
                (Some(FLAT), true, Some(ROCK), [false, true, false]),
                (Some(FLAT), true, Some(FLAT), [false, false, false]),
            ];
            let mut places = BTreeMap::new();
            for (master, on, own, bars) in cases {
                handle.set_master_equalizer_on(on);
                if let Some(master) = master {
                    handle.set_master_equalizer(master.into()).unwrap();
                }
                if let Some(own) = own {
                    handle.set_equalizer(MUSIC, own.into()).unwrap();
                }
                model.update(cx, |model, cx| model.refresh(cx));
                for (presentation, width) in [
                    (Presentation::Popover, 308.0),
                    (Presentation::Popover, 548.0),
                    (Presentation::Window, 548.0),
                ] {
                    let at = format!("{name}, {master:?} {on} {own:?}, {presentation:?} {width}");
                    let strips = presentation == Presentation::Window;
                    let shown = model.clone();
                    let (view, cx) = cx.add_window_view(|window, cx| {
                        MixerSection::new(shown, width, presentation, window, cx)
                    });
                    let height = view.update(cx, |view, cx| {
                        view.model.read(cx).wanted_height(width, presentation, cx)
                    });
                    cx.simulate_resize(gpui::size(px(width), px(height)));
                    BUTTON_WORDS.take();
                    for _ in 0..2 {
                        cx.update(|window, cx| window.draw(cx).clear(cx));
                    }
                    let words = BUTTON_WORDS.take();
                    let speakers = if strips {
                        (logic::SPEAKERS_STRIP, "strip-select-@speakers".to_string())
                    } else {
                        ("master-speakers", "master-equalizer".to_string())
                    };
                    let app = |key: &'static str| {
                        let button = if strips { "strip-select" } else { "equalizer" };
                        (key, format!("{button}-{key}"))
                    };
                    let subjects = [speakers, app(MUSIC), app(BROWSER)];
                    for ((id, button), barred) in subjects.into_iter().zip(bars) {
                        let at = format!("{at}: {id}");
                        let bar = if strips { "changed-panel" } else { "processed" };
                        let bar = cx.debug_bounds(String::leak(format!("{bar}-{id}")));
                        assert_eq!(bar.is_some(), barred, "{at}");
                        let Some(bounds) = cx.debug_bounds(String::leak(button.clone())) else {
                            assert!(id == "master-speakers" && !on, "{at}: a button");
                            continue;
                        };
                        let line = if strips { "\nEqualizer" } else { WORDS };
                        assert_eq!(words[&button].contains(line), barred, "{at}: {words:?}");
                        assert_ne!(words[&button].trim(), WORDS.trim(), "{at}: its own words");
                        let place = (strips, width as u32, button);
                        assert_eq!(*places.entry(place).or_insert(bounds), bounds, "{at}");
                        let Some(bar) = bar else { continue };
                        assert_eq!(bar.size, gpui::size(px(14.0), px(2.0)), "{at}");
                        assert_eq!(bar.center().x, bounds.center().x, "{at}: centred");
                        assert_eq!(bar.top(), bounds.bottom() + px(1.0), "{at}: under it");
                        assert!(bar.bottom() <= px(height), "{at}: not cut off");
                    }
                    let control = cx.debug_bounds("mixer-control-com.apple.Music").unwrap();
                    let place = (strips, width as u32, "control".into());
                    assert_eq!(*places.entry(place).or_insert(control), control, "{at}");
                    for id in [
                        "processed-us.zoom.xos",
                        "changed-panel-us.zoom.xos",
                        "equalizer-us.zoom.xos",
                    ] {
                        assert!(
                            cx.debug_bounds(id).is_none(),
                            "{at}: a call app is never shaped"
                        );
                    }
                    cx.update(|window, _| window.remove_window());
                }
            }
        }
    }

    #[gpui::test]
    fn each_button_has_a_bar_only_while_what_it_sets_changes_the_sound(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::service::{AppOutput, Lost, ReplayProblem};
        use toolcrab_platform::{BoostProblem, TapError};
        const BROWSER: &str = "com.example.Browser";
        const VOLUME: &str = "\nToolcrab changes this app's volume";
        const BALANCE: &str = "\nThe balance is off centre";
        const NOTHING: (u16, bool, i32, Option<bool>) = (100, false, 0, None);
        let zoom =
            r#"{"version":1,"apps":{"us.zoom.xos":{"volume":40,"muted":true,"balance":30}}}"#;
        let (_setup, model) = running_model("au-ui-bars", zoom, true, true, cx);
        let order = ["us.zoom.xos", MUSIC, BROWSER].map(str::to_string).to_vec();
        model.update(cx, |model, cx| {
            model.set_manual_order(order, cx);
            model.refresh(cx);
        });
        let fine = (None, None);
        let failed = (Some(TapError::ProcessesGone), None);
        let lost = |lost| {
            let why = BoostProblem::Helper;
            (None, Some(ReplayProblem { lost, why }))
        };
        // The browser's volume, mute, balance and own device (is it connected?), what of it is not
        // heard, the speakers' balance, and the bars: volume, balance, output, the speakers'
        // balance. Music stays neutral.
        let cases = [
            (NOTHING, fine.clone(), 0, [false; 4]),
            ((99, false, -1, Some(true)), fine.clone(), 1, [true; 4]),
            (
                (100, true, 0, Some(false)),
                fine.clone(),
                0,
                [true, false, false, false],
            ),
            (
                (100, false, 40, None),
                fine.clone(),
                -40,
                [false, true, false, true],
            ),
            ((101, false, 0, None), fine, 0, [true, false, false, false]),
            ((50, true, 30, Some(true)), failed, 0, [false; 4]),
            (
                (150, false, 30, None),
                lost(Lost::Boost),
                0,
                [false, true, false, false],
            ),
            (
                (80, false, 0, None),
                lost(Lost::Equalizer),
                0,
                [true, false, false, false],
            ),
        ];
        let mut places = BTreeMap::new();
        for (browser, problem, speakers, bars) in cases {
            model.update(cx, |model, _| {
                model.output_balance = Some(speakers);
                let app = model
                    .apps
                    .iter_mut()
                    .find(|app| app.key().as_deref() == Some(BROWSER))
                    .unwrap();
                let output;
                (app.volume, app.muted, app.balance, output) = browser;
                (app.tap_error, app.boost_problem) = problem.clone();
                app.output = output.map(|connected| AppOutput {
                    uid: "hdmi".into(),
                    name: "HDMI".into(),
                    connected,
                });
            });
            for (presentation, width) in [
                (Presentation::Popover, 308.0),
                (Presentation::Popover, 548.0),
                (Presentation::Window, 548.0),
            ] {
                let strips = presentation == Presentation::Window;
                let at = format!("{browser:?} {problem:?} {speakers}, {presentation:?} {width}");
                let shown = model.clone();
                let (view, cx) = cx.add_window_view(|window, cx| {
                    MixerSection::new(shown, width, presentation, window, cx)
                });
                let height = view.update(cx, |view, cx| {
                    view.model.read(cx).wanted_height(width, presentation, cx)
                });
                cx.simulate_resize(gpui::size(px(width), px(height)));
                BUTTON_WORDS.take();
                for _ in 0..2 {
                    cx.update(|window, cx| window.draw(cx).clear(cx));
                }
                let words = BUTTON_WORDS.take();
                let mut expected = Vec::new();
                for (key, bars) in [(BROWSER, bars), (MUSIC, [false; 4])] {
                    expected.push((
                        format!("mute-{key}"),
                        format!("changed-volume-{key}"),
                        bars[0],
                        Some(VOLUME),
                    ));
                    if !strips {
                        expected.push((
                            format!("balance-{key}"),
                            format!("changed-balance-{key}"),
                            bars[1],
                            None,
                        ));
                    }
                    if !strips {
                        expected.push((
                            format!("device-{key}"),
                            format!("changed-output-{key}"),
                            bars[2],
                            None,
                        ));
                    }
                }
                if !strips {
                    expected.push((
                        "mixer-balance".into(),
                        "changed-balance-device".into(),
                        bars[3],
                        Some(BALANCE),
                    ));
                }
                for (button, selector, barred, second) in expected {
                    let at = format!("{at}: {button}");
                    let bounds = cx.debug_bounds(String::leak(button.clone())).expect(&at);
                    let bar = cx.debug_bounds(String::leak(selector));
                    assert_eq!(bar.is_some(), barred, "{at}");
                    let text = &words[&button];
                    match second.filter(|_| barred) {
                        Some(second) => assert!(text.ends_with(second), "{at}: {text}"),
                        None => assert!(!text.contains('\n'), "{at}: {text}"),
                    }
                    let place = (strips, width as u32, button);
                    assert_eq!(*places.entry(place).or_insert(bounds), bounds, "{at}");
                    let Some(bar) = bar else { continue };
                    assert_eq!(bar.size, gpui::size(px(14.0), px(2.0)), "{at}");
                    assert_eq!(bar.center().x, bounds.center().x, "{at}: centred");
                    assert_eq!(bar.top(), bounds.bottom() + px(1.0), "{at}: under it");
                    assert!(bar.bottom() <= px(height), "{at}: not cut off");
                }
                let mute = cx.debug_bounds("mute-us.zoom.xos");
                assert!(mute.is_some(), "{at}: shown, disabled");
                for id in ["volume", "balance", "output"] {
                    let id = String::leak(format!("changed-{id}-us.zoom.xos"));
                    assert!(cx.debug_bounds(id).is_none(), "{at}: {id}");
                }
                cx.update(|window, _| window.remove_window());
            }
        }
    }

    #[gpui::test]
    fn a_strips_select_button_sums_up_what_its_panel_changes(cx: &mut gpui::TestAppContext) {
        use crate::service::AppOutput;
        use toolcrab_platform::equalizer::EqPreset;
        const BROWSER: &str = "com.example.Browser";
        const SPEAKERS: &str = logic::SPEAKERS_STRIP;
        const ROCK: &str = "Equalizer: Rock";
        const ALL_ROCK: &str = "Equalizer for all apps: Rock";
        #[derive(Debug, Clone, Default)]
        struct Case {
            volume: Option<u16>,
            muted: bool,
            balance: i32,
            connected: Option<bool>,
            equalizer: bool,
            /// The browser's tap failed.
            failed: bool,
            /// The master, which Music and the browser follow without an own equalizer.
            master: bool,
            speakers: Option<i32>,
            /// The lines of the browser's button and of the speakers'.
            words: [&'static [&'static str]; 2],
        }
        let none = Case::default();
        let cases = [
            none.clone(),
            Case {
                speakers: Some(0),
                ..none.clone()
            },
            Case {
                volume: Some(40),
                ..none.clone()
            },
            Case {
                muted: true,
                ..none.clone()
            },
            Case {
                equalizer: true,
                words: [&[ROCK], &[]],
                ..none.clone()
            },
            Case {
                balance: -1,
                words: [&["Balance: L 1"], &[]],
                ..none.clone()
            },
            Case {
                connected: Some(true),
                words: [&["Plays on HDMI"], &[]],
                ..none.clone()
            },
            Case {
                master: true,
                words: [&[ROCK], &[ALL_ROCK]],
                ..none.clone()
            },
            Case {
                speakers: Some(1),
                words: [&[], &["Balance: R 1"]],
                ..none.clone()
            },
            Case {
                volume: Some(99),
                muted: true,
                balance: 30,
                connected: Some(true),
                equalizer: true,
                failed: false,
                master: true,
                speakers: Some(-30),
                words: [
                    &["Plays on HDMI", "Balance: R 30", ROCK],
                    &["Balance: L 30", ALL_ROCK],
                ],
            },
            Case {
                balance: 30,
                connected: Some(true),
                equalizer: true,
                failed: true,
                ..none.clone()
            },
        ];
        let saved = r#"{"version":1,"apps":{},"master_equalizer":"rock"}"#;
        let (setup, model) = running_model("au-ui-summary", saved, false, true, cx);
        let order = ["us.zoom.xos", MUSIC, BROWSER].map(str::to_string).to_vec();
        model.update(cx, |model, cx| model.set_manual_order(order, cx));
        let mut places = BTreeMap::new();
        for case in cases {
            setup.handle.set_master_equalizer_on(case.master);
            let browser = |app: &&mut AudioApp| app.key().as_deref() == Some(BROWSER);
            model.update(cx, |model, cx| {
                model.refresh(cx);
                model.output_balance = case.speakers;
                let app = model.apps.iter_mut().find(browser).unwrap();
                app.volume = case.volume.unwrap_or(100);
                app.muted = case.muted;
                app.balance = case.balance;
                app.tap_error = case
                    .failed
                    .then_some(toolcrab_platform::TapError::ProcessesGone);
                app.output = case.connected.map(|connected| AppOutput {
                    uid: "hdmi".into(),
                    name: "HDMI".into(),
                    connected,
                });
                if case.equalizer {
                    app.equalizer = EqPreset::Rock.into();
                    app.equalizer_own = Some(EqPreset::Rock.into());
                    app.equalizer_bands = [3; BANDS];
                }
            });
            for selected in [None, Some(BROWSER), Some(SPEAKERS)] {
                let at = format!("{case:?}, {selected:?}");
                model.update(cx, |model, cx| {
                    model.set_strip_selected(selected.map(str::to_string), cx);
                });
                let shown = model.clone();
                let (_, cx) = cx.add_window_view(|window, cx| {
                    MixerSection::new(shown, 548.0, Presentation::Window, window, cx)
                });
                cx.simulate_resize(gpui::size(px(548.0), px(1200.0)));
                BUTTON_WORDS.take();
                for _ in 0..2 {
                    cx.update(|window, cx| window.draw(cx).clear(cx));
                }
                let words = BUTTON_WORDS.take();
                let volume = case.muted || case.volume.is_some();
                let strips = [
                    (BROWSER, case.words[0], volume),
                    (SPEAKERS, case.words[1], false),
                ];
                for (key, lines, volume) in strips {
                    let at = format!("{at}: {key}");
                    let click = logic::strip_select_tooltip(selected == Some(key), &[]);
                    let button = format!("strip-select-{key}");
                    let expected = std::iter::once(click.as_str())
                        .chain(lines.iter().copied())
                        .collect::<Vec<_>>();
                    assert_eq!(words[&button].lines().collect::<Vec<_>>(), expected, "{at}");

                    let mut find = |id: String| cx.debug_bounds(String::leak(id));
                    let frame = find(format!("strip-{key}")).expect(&at);
                    let select = find(button).expect(&at);
                    let place = places.entry(key).or_insert((frame, select));
                    assert_eq!(*place, (frame, select), "{at}: nothing moves");
                    let summary = find(format!("changed-panel-{key}"));
                    assert_eq!(summary.is_some(), !lines.is_empty(), "{at}");
                    let loudness = find(format!("changed-volume-{key}"));
                    assert_eq!(
                        loudness.is_some(),
                        volume,
                        "{at}: the mute button's own bar"
                    );
                    if let Some(bar) = summary {
                        assert_eq!(bar.center().x, select.center().x, "{at}: centred");
                        assert_eq!(bar.top(), select.bottom() + px(1.0), "{at}: under it");
                    }
                    let inside = frame.bottom() - px(logic::STRIP_FRAME);
                    for bar in summary.into_iter().chain(loudness) {
                        assert!(bar.bottom() <= inside, "{at}: clear of the frame");
                    }
                }
                cx.update(|window, _| window.remove_window());
            }
        }
    }

    #[gpui::test]
    fn a_device_button_says_own_device_with_its_bar_and_is_never_lit(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::service::AppOutput;
        const BUTTON: &str = "device-com.apple.Music";
        const BAR: &str = "changed-output-com.apple.Music";
        const BALANCE: &str = "strip-panel-app-balance-row";
        let file = r#"{"version":1,"apps":{}}"#;
        let (_setup, model) = running_model("au-ui-device", file, true, true, cx);
        model.update(cx, |model, cx| {
            model.set_strip_selected(Some(MUSIC.into()), cx);
        });
        let mut places = BTreeMap::new();
        for connected in [None, Some(true), Some(false), None] {
            model.update(cx, |model, _| {
                let music = |app: &&mut AudioApp| app.key().as_deref() == Some(MUSIC);
                let app = model.apps.iter_mut().find(music).unwrap();
                app.output = connected.map(|connected| AppOutput {
                    uid: "hdmi".into(),
                    name: "HDMI".into(),
                    connected,
                });
            });
            for (presentation, width) in [
                (Presentation::Popover, 308.0),
                (Presentation::Popover, 548.0),
                (Presentation::Window, 308.0),
                (Presentation::Window, 548.0),
            ] {
                let at = format!("{connected:?}, {presentation:?} {width}");
                LIT_BUTTONS.take();
                let drawn = drawn_at(&model, presentation, width, &[BUTTON, BAR, BALANCE], cx);
                assert_eq!(LIT_BUTTONS.take().get(BUTTON), Some(&false), "{at}: lit");
                let [button, bar, balance] = drawn[..] else {
                    unreachable!()
                };
                let button = button.expect(&at);
                assert_eq!(bar.is_some(), connected == Some(true), "{at}");
                let strips = presentation == Presentation::Window;
                assert_eq!(balance.is_some(), strips, "{at}: the panel's next line");
                let place = places.entry((strips, width as u32));
                assert_eq!(
                    *place.or_insert((button, balance)),
                    (button, balance),
                    "{at}"
                );
                let Some(bar) = bar else { continue };
                assert_eq!(bar.center().x, button.center().x, "{at}: centred");
                assert_eq!(bar.top(), button.bottom() + px(1.0), "{at}: under it");
                if let Some(balance) = balance {
                    assert!(bar.bottom() < balance.top(), "{at}: clear of the next line");
                }
            }
        }
    }

    #[gpui::test]
    fn a_button_is_lit_only_while_its_row_is_open(cx: &mut gpui::TestAppContext) {
        let rock = r#"{"version":1,"apps":{"com.apple.Music":{"volume":100,"muted":false,"equalizer":"pop"}},"master_equalizer":"rock"}"#;
        let (_setup, model) = running_model("au-ui-lit", rock, true, true, cx);
        let app = |extra| ExtraRow::App(MUSIC.into(), extra);
        let rows = [
            ("balance-com.apple.Music", app(AppExtra::Balance)),
            ("equalizer-com.apple.Music", app(AppExtra::Equalizer)),
            ("master-equalizer", ExtraRow::MasterEqualizer),
            ("mixer-balance", ExtraRow::DeviceBalance),
        ];
        const BARS: [&str; 4] = [
            "changed-balance-com.apple.Music",
            "processed-com.apple.Music",
            "processed-master-speakers",
            "changed-balance-device",
        ];
        for balance in [0, 30] {
            let open = rows.iter().map(|(_, row)| Some(row.clone()));
            for open in open.chain([None]) {
                model.update(cx, |model, _| {
                    model.extra_open = open.clone();
                    model.output_balance = Some(balance);
                    let music = |app: &&mut AudioApp| app.key().as_deref() == Some(MUSIC);
                    model.apps.iter_mut().find(music).unwrap().balance = balance;
                });
                for width in [308.0, 548.0] {
                    LIT_BUTTONS.take();
                    let bars = drawn_at(&model, Presentation::Popover, width, &BARS, cx);
                    let lit = LIT_BUTTONS.take();
                    let at = format!("{balance}, {open:?}, {width}");
                    for (button, row) in &rows {
                        assert_eq!(lit[*button], open.as_ref() == Some(row), "{at}: {button}");
                    }
                    let shown = bars.iter().map(Option::is_some).collect::<Vec<_>>();
                    assert_eq!(shown, [balance != 0, true, true, balance != 0], "{at}");
                }
            }
        }
    }

    #[gpui::test]
    fn an_app_the_master_leaves_on_its_own_device_says_so_and_has_no_bar_or_place_in_the_count(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::tests::plays_to;
        const BROWSER: &str = "com.example.Browser";
        let rock = r#"{"version":1,"apps":{},"master_equalizer":"rock"}"#;
        let (setup, model) = running_model("au-ui-left-out", rock, true, true, cx);
        let on_hdmi: &[(u32, &str)] = &[(101, "hdmi"), (102, "hdmi")];
        for (own, shaped) in [(&[][..], true), (on_hdmi, false), (&[][..], true)] {
            plays_to(&setup, own, Some("speakers"));
            model.update(cx, |model, cx| {
                model.extra_open = Some(ExtraRow::App(BROWSER.into(), AppExtra::Equalizer));
                model.set_strip_selected(Some(BROWSER.into()), cx);
                model.refresh(cx);
                assert_eq!(model.processing().apps, usize::from(shaped));
            });
            for presentation in [Presentation::Popover, Presentation::Window] {
                let target = EqTarget::App(BROWSER.into());
                let line = model.read_with(cx, |model, _| model.processing_line(&target));
                assert_eq!(
                    line,
                    Some(if shaped {
                        processing::Line::FollowsMaster
                    } else {
                        processing::Line::LeftOut
                    })
                );
                drawn_height(&model, presentation, 548.0, true, cx);
                let shown = model.clone();
                let (_, cx) = cx.add_window_view(|window, cx| {
                    MixerSection::new(shown, 548.0, presentation, window, cx)
                });
                cx.simulate_resize(gpui::size(px(548.0), px(900.0)));
                for _ in 0..2 {
                    cx.update(|window, cx| window.draw(cx).clear(cx));
                }
                let [browser, music] = if presentation == Presentation::Window {
                    [
                        "changed-panel-com.example.Browser",
                        "changed-panel-com.apple.Music",
                    ]
                } else {
                    ["processed-com.example.Browser", "processed-com.apple.Music"]
                };
                let bar = cx.debug_bounds(browser);
                assert_eq!(bar.is_some(), shaped, "{presentation:?}");
                assert!(cx.debug_bounds(music).is_some());
                cx.update(|window, _| window.remove_window());
            }
        }
    }
}
