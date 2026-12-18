//! The mixer section of the menu-bar popover (gpui + gpui-component): one row per app with a
//! volume slider, a mute toggle and a reset button, on two lines when the section is narrow
//! (`logic::row_layout` on the measured width). Every change goes through `AudioHandle`
//! (the same service calls the commands use), which returns at once; the new state comes back
//! through the handle's change notification.

pub mod contract;
pub mod logic;
mod master;

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use futures::StreamExt;
use gpui::prelude::*;
use gpui::{
    AnyView, App, Context, Entity, FocusHandle, Image, ImageFormat, KeyBinding, MouseButton,
    ObjectFit, ScrollHandle, SharedString, Subscription, Task, Window, actions, canvas, div, img,
    px, relative,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::menu::{DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_component::slider::{Slider, SliderEvent, SliderState};
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Disableable, Selectable, Sizable, h_flex, v_flex};
use toolcrab_ui::scroll::ChainScroll as _;
use toolcrab_ui::sortable::Sortable;
use toolcrab_ui::{
    Lucide, QuickItem, QuickShape, Section, ShowSection, balance_icon, icon_button, t, tokens,
};

use crate::service::{AudioApp, EqChoice, Level, MAX_BALANCE};
use crate::{AudioHandle, SortMode};
use logic::{
    ANIMATION_FRAME, AppExtra, BALANCE_ROW_HEIGHT, BUTTON_LINE_HEIGHT, FINE_STEP, LEVEL_REFRESH,
    LEVEL_SHOWN, METER_BAR_GAP, METER_BAR_WIDTH, METER_BARS, METER_BUTTONS_GAP, METER_HEIGHT,
    METER_WIDTH, MixerOrder, NAME_WIDTH, NARROW_LINE_HEIGHT, NARROW_NAME_WIDTH, PERCENT_WIDTH,
    RowLayout, SHOWN_WITHIN, STEP, balance_label, bar_heights, bar_time, is_listed, meter_bars,
    mixer_height, move_selection, mute_tooltip, on_screen, percent_text, permission_refused,
    row_gap, row_height, row_key, row_layout, shows_boost, shows_reset, snap, sort_tooltip, step,
};
use toolcrab_platform::equalizer::{BAND_HZ, BANDS, MAX_BAND_DB};

const CONTEXT: &str = "MixerSection";
/// Icons are fetched at twice their size for Retina screens.
const ICON_PIXELS: u32 = (tokens::APP_ICON * 2.0) as u32;
/// Wide enough for "Centre" and "L 100".
const BALANCE_LABEL_WIDTH: f32 = 40.0;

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
    cx.bind_keys(key_bindings());
}

fn key_bindings() -> Vec<KeyBinding> {
    let context = Some(CONTEXT);
    vec![
        KeyBinding::new("up", SelectPrevious, context),
        KeyBinding::new("down", SelectNext, context),
        KeyBinding::new("left", VolumeDown, context),
        KeyBinding::new("right", VolumeUp, context),
        KeyBinding::new("shift-left", VolumeDownFine, context),
        KeyBinding::new("shift-right", VolumeUpFine, context),
        KeyBinding::new("m", ToggleMute, context),
        KeyBinding::new("r", ResetVolume, context),
        KeyBinding::new("backspace", ResetVolume, context),
        KeyBinding::new("alt-shift-up", MoveRowUp, context),
        KeyBinding::new("alt-shift-down", MoveRowDown, context),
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
    /// The system output mute (`None`: the device has no mute control).
    output_muted: Option<bool>,
    /// The microphone mute (`None`: the input device has no mute control).
    input_muted: Option<bool>,
    /// The output balance, -100 to 100 (`None`: the device has none).
    output_balance: Option<i32>,
    /// The balance row under the header is open (in every view of the mixer).
    balance_open: bool,
    /// The row key of the app whose extra row (balance or equalizer) is open, and which one:
    /// at most one in the mixer.
    app_extra_open: Option<(String, AppExtra)>,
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

impl AudioModel {
    /// Creates the model and starts listening for changes. Create it once per app: the
    /// handle keeps one change listener.
    pub fn new(handle: AudioHandle, cx: &mut App) -> Entity<Self> {
        // The service calls back on its own threads; a channel brings the news to the UI thread.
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
                balance_open: false,
                app_extra_open: None,
                handle,
                icons: HashMap::new(),
                sort: SortMode::default(),
                on_sort_change: None,
                manual_order: Vec::new(),
                on_order_change: None,
                on_listen_change: None,
                on_controls_change: None,
            };
            // Icons load in the background from the start, not when the mixer is first shown.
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

    /// How tall the mixer wants to be now when it is `width` points wide (its rows, the
    /// permission notice, the balance rows and the equalizer row).
    pub fn wanted_height(&self, width: f32) -> f32 {
        let rows = self.apps.iter().filter(|app| is_listed(app)).count();
        let layout = row_layout(width);
        let master = self.master_rows();
        mixer_height(rows, permission_refused(&self.apps), layout)
            + logic::master_rows_space(master)
            + logic::mic_notice_space(self.mic_notice(master))
            + logic::balance_row_space(self.balance_shown())
            + logic::app_balance_row_space(self.app_balance_shown().is_some(), layout)
            + logic::app_equalizer_row_space(self.app_equalizer_shown().is_some(), layout, width)
    }

    /// The app whose extra row is on screen, and which one: opened, listed and controllable,
    /// and for the equalizer offered here.
    fn app_extra_shown(&self) -> Option<(&AudioApp, AppExtra)> {
        let (key, extra) = self.app_extra_open.as_ref()?;
        if *extra == AppExtra::Equalizer && !self.handle.equalizer_offered() {
            return None;
        }
        self.apps
            .iter()
            .find(|app| is_listed(app) && app.controllable && row_key(app) == *key)
            .map(|app| (app, *extra))
    }

    /// The app whose balance row is on screen.
    fn app_balance_shown(&self) -> Option<&AudioApp> {
        self.app_extra_shown()
            .filter(|(_, extra)| *extra == AppExtra::Balance)
            .map(|(app, _)| app)
    }

    /// The app whose equalizer row is on screen.
    fn app_equalizer_shown(&self) -> Option<&AudioApp> {
        self.app_extra_shown()
            .filter(|(_, extra)| *extra == AppExtra::Equalizer)
            .map(|(app, _)| app)
    }

    /// The balance row is on screen: opened, and the device has a balance.
    fn balance_shown(&self) -> bool {
        self.balance_open && self.output_balance.is_some()
    }

    /// Every app using audio, as last reported.
    pub fn apps(&self) -> &[AudioApp] {
        &self.apps
    }

    /// The last update that saw an app playing or saw the last one stop; while an app plays,
    /// `apps` says so and this may be older.
    pub fn played_at(&self) -> Option<Instant> {
        self.played_at
    }

    /// Re-reads the apps from the service. `audible` is measured, not reported, so a view
    /// that holds the meters' lease calls this on a timer to see it change.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let was_playing = self.apps.iter().any(|app| app.playing);
        self.apps = self.handle.apps();
        if was_playing || self.apps.iter().any(|app| app.playing) {
            self.played_at = Some(Instant::now());
        }
        self.output_muted = self.handle.output_muted();
        self.input_muted = self.handle.input_muted();
        self.output_balance = self.handle.output_balance();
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
                        // A row standing for an app identity has no process to ask.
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

/// The mixer's section for the popover, the island or the main window. `model` is the app's
/// one `AudioModel`; `expected_width` is the section's width before it is first drawn (it is
/// measured after).
pub fn section(
    model: Entity<AudioModel>,
    expected_width: f32,
    window: &mut Window,
    cx: &mut App,
) -> Section {
    let view = cx.new(|cx| MixerSection::new(model, expected_width, window, cx));
    let height_view = view.clone();
    let focus_view = view.clone();
    Section {
        id: "audio",
        title_key: toolcrab_ui::key!("audio.section.title"),
        // Not the speaker: that is the output-mute button in the quick strip above the tabs.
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

/// A narrow row's spectrum meter (see `MixerSection::spectrum`).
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

/// The section view: an optional permission notice, then the rows.
pub struct MixerSection {
    model: Entity<AudioModel>,
    sliders: HashMap<String, RowSlider>,
    /// Row keys in display order (see `MixerOrder`).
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
    /// The row key of the open equalizer row's app and the band whose slider is held down.
    eq_dragging: Option<(String, usize)>,
    _eq_events: Vec<Subscription>,
    selected: Option<String>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    /// The section's width at the last paint; it picks the row layout.
    width: Rc<Cell<f32>>,
    /// When the section was last drawn; it is not drawn while another section is shown.
    drawn_at: Instant,
    /// The smoothed level of each metered app, read on the timer.
    levels: BTreeMap<String, f32>,
    master: master::MasterSliders,
    /// The smoothed level of each running device level, read on the timer.
    device_levels: BTreeMap<toolcrab_platform::AudioSide, f32>,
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
    pub fn new(
        model: Entity<AudioModel>,
        expected_width: f32,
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
        Self {
            eq_sliders,
            eq_dragging: None,
            _eq_events: eq_events,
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
            scroll: ScrollHandle::new(),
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

    /// Levels are measured, not reported, so they are read on a timer, only while shown. While
    /// an indicator shows, the timer ticks faster to animate it and reads levels every
    /// `LEVEL_REFRESH`.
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
    /// samples), and the app list (for `audible`).
    fn read_levels(&mut self, cx: &mut Context<Self>) {
        let handle = self.model.read(cx).handle.clone();
        handle.refresh_players();
        self.levels = handle.levels();
        self.device_levels = handle.device_levels();
        if row_layout(self.width.get()) == RowLayout::Narrow {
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

    /// How tall the section wants to be now.
    pub fn height(&self, cx: &App) -> f32 {
        self.model.read(cx).wanted_height(self.width.get())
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
        let app = self.app(self.selected.as_deref()?, cx)?;
        app.controllable.then_some(app)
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
        let model = self.model.read(cx);
        let open = model.app_balance_shown().map(row_key);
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
                model.app_balance_shown().map(|app| app.balance),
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
                    self.model.read(cx).app_balance_shown().map(row_key),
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

    /// Sets the balance of the app whose balance row is open.
    fn set_app_balance(&mut self, balance: i32, cx: &mut Context<Self>) {
        let Some(app) = self.model.read(cx).app_balance_shown().cloned() else {
            return;
        };
        self.change(
            &app,
            |handle, id| handle.set_balance(id, i64::from(balance)),
            cx,
        );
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
                self.eq_dragging = logic::hold_after_change(
                    self.model.read(cx).app_equalizer_shown().map(row_key),
                    drags(self.pressed, window),
                )
                .map(|key| (key, band));
                if value.end() != f32::from(db) {
                    state.update(cx, |state, cx| state.set_value(f32::from(db), window, cx));
                }
                self.set_app_equalizer_band(band, db, cx);
            }
            SliderEvent::Release(_) => {
                self.eq_dragging = None;
                cx.notify();
            }
        }
    }

    /// Sets one band of the open equalizer row's app; the model turns its choice to "Custom".
    fn set_app_equalizer_band(&mut self, band: usize, db: i8, cx: &mut Context<Self>) {
        let Some(app) = self.model.read(cx).app_equalizer_shown().cloned() else {
            return;
        };
        self.change(
            &app,
            |handle, id| handle.set_equalizer_band(id, band, i64::from(db)),
            cx,
        );
    }

    /// Moves the band sliders to the open equalizer row's curve, except the one held down.
    fn sync_eq_sliders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let open = self.model.read(cx).app_equalizer_shown();
        let (key, bands) = (open.map(row_key), open.map(|app| app.equalizer_bands));
        if !logic::still_held(
            self.eq_dragging.as_ref().map(|(key, _)| key),
            drags(self.pressed, window),
            key.as_ref(),
        ) {
            self.eq_dragging = None;
        }
        let Some(bands) = bands else {
            return;
        };
        let held = self.eq_dragging.as_ref().map(|(_, band)| *band);
        let values = logic::band_slider_values(bands, held);
        for (slider, value) in self.eq_sliders.clone().iter().zip(values) {
            if let Some(db) = value
                && slider.read(cx).value().end() != f32::from(db)
            {
                slider.update(cx, |state, cx| state.set_value(f32::from(db), window, cx));
            }
        }
    }

    /// Sets the equalizer (a preset or the custom curve) of the app whose equalizer row is open.
    fn set_app_equalizer(&mut self, choice: EqChoice, cx: &mut Context<Self>) {
        let Some(app) = self.model.read(cx).app_equalizer_shown().cloned() else {
            return;
        };
        self.change(&app, |handle, id| handle.set_equalizer(id, choice), cx);
    }

    /// Sets every band of the open equalizer row's app's custom curve to 0 dB.
    fn reset_app_equalizer(&mut self, cx: &mut Context<Self>) {
        let Some(app) = self.model.read(cx).app_equalizer_shown().cloned() else {
            return;
        };
        self.change(
            &app,
            |handle, id| handle.set_equalizer_bands(id, &[0; BANDS]),
            cx,
        );
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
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
        if let Some(app) = self.selected_app(cx) {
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
        if let Some(app) = self.selected_app(cx) {
            self.toggle_mute(&app, cx);
        }
    }

    fn move_row_up(&mut self, _: &MoveRowUp, _: &mut Window, cx: &mut Context<Self>) {
        self.move_selected_row(-1, cx);
    }

    fn move_row_down(&mut self, _: &MoveRowDown, _: &mut Window, cx: &mut Context<Self>) {
        self.move_selected_row(1, cx);
    }

    fn move_selected_row(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(key) = self.selected.clone() else {
            return;
        };
        if let Some(order) = toolcrab_ui::sortable::move_by(&self.order, &key, delta) {
            self.model.update(cx, |model, cx| model.reorder(&order, cx));
        }
    }

    fn reset_selected(&mut self, _: &ResetVolume, _: &mut Window, cx: &mut Context<Self>) {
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The balance is not watched: read it again each time the mixer comes on screen.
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
        // Renews the panel's lease while shown; returns at once (the controller starts the
        // meters).
        self.model.read(cx).handle.keep_panel();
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
        self.sync_master_sliders(window, cx);
        let device_balance = self.model.read(cx).balance_shown().then(|| {
            let balance = self.model.read(cx).output_balance.unwrap_or(0);
            let entity = cx.entity();
            balance_row(
                "mixer-balance",
                &self.balance_slider,
                balance,
                move |cx| entity.update(cx, |this, cx| this.set_balance(0, cx)),
                cx,
            )
        });
        let app_extra = self
            .model
            .read(cx)
            .app_extra_shown()
            .map(|(app, extra)| (row_key(app), extra));
        // The real width, measured at paint; a change draws the layout again next frame.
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
        let layout = row_layout(self.width.get());

        let master = self.render_master(
            self.model.read(cx).master_rows(),
            layout,
            device_balance.map(IntoElement::into_any_element),
            cx,
        );
        let notice = permission_refused(&apps)
            .then(|| render_notice(audio_capture_notice(self.model.read(cx).handle.clone()), cx));
        let ducked = self
            .model
            .read(cx)
            .handle
            .ducked()
            .then(|| render_ducked(cx));
        let body = if self.order.is_empty() {
            div()
                .h(px(tokens::EMPTY_STATE_HEIGHT))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(tokens::TEXT_BODY))
                .text_color(cx.theme().muted_foreground)
                .child(t!("audio.mixer.empty"))
                .into_any_element()
        } else {
            let model = self.model.clone();
            let rows_order = Sortable::new(
                "mixer-rows",
                self.order
                    .iter()
                    .map(|key| SharedString::from(key.clone()))
                    .collect(),
                gpui::Axis::Vertical,
                Rc::new(move |order, _, cx| {
                    let order: Vec<String> = order.iter().map(|key| key.to_string()).collect();
                    model.update(cx, |model, cx| model.reorder(&order, cx));
                }),
            );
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
                    let extra = open.map(|extra| match extra {
                        AppExtra::Balance => tracking_press(
                            balance_row(
                                "app-balance",
                                &self.app_balance_slider,
                                app.balance,
                                move |cx| entity.update(cx, |this, cx| this.set_app_balance(0, cx)),
                                cx,
                            ),
                            cx,
                        )
                        .into_any_element(),
                        AppExtra::Equalizer => {
                            let reset = entity.clone();
                            tracking_press(
                                equalizer_row(
                                    app.equalizer,
                                    logic::equalizer_reset_enabled(app),
                                    &self.eq_sliders,
                                    self.width.get(),
                                    move |choice, cx| {
                                        entity.update(cx, |this, cx| {
                                            this.set_app_equalizer(choice, cx)
                                        })
                                    },
                                    move |cx| {
                                        reset.update(cx, |this, cx| this.reset_app_equalizer(cx))
                                    },
                                    cx,
                                ),
                                cx,
                            )
                        }
                        .into_any_element(),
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

        v_flex()
            .key_context(CONTEXT)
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
            .relative()
            .size_full()
            .gap(px(tokens::GAP))
            .child(measure)
            .child(self.render_header(cx))
            .children(master)
            .child(self.render_divider(cx))
            .children(notice)
            .children(ducked)
            .child(body)
    }
}

impl MixerSection {
    /// The header row: the output picker, the device's balance button and, at the edge, the
    /// button that opens the device rows (none when there are none).
    fn render_header(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let controls_model = self.model.clone();
        let controls = self.model.read(cx).device_rows().any().then(|| {
            let open = self.model.read(cx).handle.device_controls_open();
            let (icon, tooltip) = logic::device_controls_toggle(open);
            icon_button("mixer-device-controls", icon, tooltip)
                .flex_none()
                .on_click(move |_, _, cx| {
                    controls_model.update(cx, |model, cx| {
                        model.set_device_controls_open(!open, cx);
                    });
                })
        });
        let balance_model = self.model.clone();
        let balance = logic::balance_button(self.model.read(cx).output_balance).map(|active| {
            icon_button("mixer-balance", balance_icon(), t!("audio.balance.tooltip"))
                .flex_none()
                .selected(active)
                .on_click(move |_, _, cx| {
                    balance_model.update(cx, |model, cx| {
                        model.balance_open = !model.balance_open;
                        cx.notify();
                    });
                })
        });
        h_flex()
            .h(px(tokens::ICON_BUTTON))
            .flex_none()
            .min_w_0()
            .gap_1()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .child(output_picker(&self.model, "mixer-output", true, cx)),
            )
            .children(balance)
            .children(controls)
    }

    /// The line between the device rows and the apps, ending in the sort toggle at the rows'
    /// right edge; kept without apps, so nothing moves when the first one appears.
    fn render_divider(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let mode = self.model.read(cx).sort;
        let model = self.model.clone();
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
            .child(
                icon_button(
                    "mixer-sort",
                    Lucide::ArrowDownWideNarrow,
                    sort_tooltip(mode),
                )
                .flex_none()
                .selected(mode == SortMode::ActiveFirst)
                .on_click(move |_, _, cx| {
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
                }),
            )
    }
}

/// A balance row: "L", the slider, "R", `balance` as text and a reset to the centre, which
/// calls `on_reset`. `id` keeps the element ids of each row apart.
fn balance_row(
    id: &str,
    slider: &Entity<SliderState>,
    balance: i32,
    on_reset: impl Fn(&mut App) + 'static,
    cx: &App,
) -> gpui::Stateful<gpui::Div> {
    let theme = cx.theme();
    let side = |text: String| div().flex_none().child(text);
    h_flex()
        .id(SharedString::from(format!("{id}-row")))
        .h(px(BALANCE_ROW_HEIGHT))
        .flex_none()
        .gap_2()
        .px_1()
        .text_size(px(tokens::TEXT_SMALL))
        .text_color(theme.muted_foreground)
        .child(side(t!("audio.balance.left_side")))
        .child(div().flex_1().min_w_0().child(Slider::new(slider)))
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
                .label(t!("audio.balance.reset"))
                .ghost()
                .xsmall()
                .flex_none()
                .disabled(balance == 0)
                .tooltip(toolcrab_ui::tooltip::text(t!(
                    "audio.balance.reset_tooltip"
                )))
                .on_click(move |_, _, cx| on_reset(cx)),
        )
}

/// An app's equalizer row: the chips (the presets and "Custom", `current` selected, a click
/// calls `on_pick`) and "Reset" (enabled by `reset_enabled`, calls `on_reset`) on as many
/// lines as a mixer `width` points wide needs (`logic::equalizer_lines`); under them a column
/// per band with its value, its slider from `sliders` and its frequency.
fn equalizer_row(
    current: EqChoice,
    reset_enabled: bool,
    sliders: &[Entity<SliderState>; BANDS],
    width: f32,
    on_pick: impl Fn(EqChoice, &mut App) + 'static,
    on_reset: impl Fn(&mut App) + 'static,
    cx: &App,
) -> gpui::Stateful<gpui::Div> {
    let on_pick = Rc::new(on_pick);
    let (_, per_line) = logic::equalizer_lines(width);
    let chips = logic::preset_chips(current).map(|(choice, on)| {
        let on_pick = on_pick.clone();
        let chip = Button::new(SharedString::from(format!("eq-{}", choice.id())))
            .label(logic::preset_label(choice))
            .xsmall()
            .w_full()
            // Only outline buttons draw a border; the same one keeps the label still.
            .border_1()
            .selected(on)
            .on_click(move |_, _, cx| on_pick(choice, cx));
        // The cell owns the width: a button's flex basis grows by its border.
        chip_cell().child(if on { chip.primary() } else { chip.outline() })
    });
    let reset = chip_cell().child(
        Button::new("eq-reset")
            .label(t!("audio.equalizer.reset"))
            .ghost()
            .xsmall()
            .w_full()
            .border_1()
            .disabled(!reset_enabled)
            .tooltip(toolcrab_ui::tooltip::text(t!(
                "audio.equalizer.reset_tooltip"
            )))
            .on_click(move |_, _, cx| on_reset(cx)),
    );
    let mut cells = chips.into_iter().chain([reset]).peekable();
    let lines = std::iter::from_fn(move || {
        cells.peek()?;
        let line: Vec<_> = cells.by_ref().take(per_line).collect();
        let filled = line.len();
        Some(
            h_flex()
                .h(px(BALANCE_ROW_HEIGHT))
                .gap_1()
                .children(line)
                // Empty places keep the last line's cells as wide as the others.
                .children((filled..per_line).map(|_| chip_cell())),
        )
    });
    v_flex()
        .id("app-equalizer-row")
        .flex_none()
        .gap_1()
        .px_1()
        .children(lines)
        .child(band_sliders(sliders, cx))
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

/// A device menu from its lines; a pick calls `on_pick`.
/// `element` with `MixerSection::pressed` set while a pointer button is down on it; seen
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
                .on_click(move |_, _, cx| on_pick(uid.clone(), cx)),
        )
    })
}

/// The system output picker: the current device's icon (and name), a menu of the devices.
fn output_picker(
    model: &Entity<AudioModel>,
    id: &'static str,
    with_name: bool,
    cx: &App,
) -> impl IntoElement + use<> {
    master::device_picker(
        model,
        id,
        toolcrab_platform::AudioSide::Output,
        with_name,
        cx,
    )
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
        let (devices, default) = self.model.read(cx).handle.outputs();
        let current = devices
            .iter()
            .find(|device| Some(&device.uid) == default.as_ref());
        let icon = current.map_or(Lucide::Speaker, |device| {
            logic::transport_icon(device.transport)
        });
        let name = current.map(|device| device.name.as_str());
        let choosable = toolcrab_platform::capabilities()
            .offers(Some(toolcrab_platform::Capability::OutputChoice));
        let tooltip = logic::output_widget_tooltip(name, choosable);
        let name = logic::output_name(name);
        let show_section = self.show_section.clone();
        h_flex().size_full().min_w_0().child(
            Button::new("widget-output-device")
                .icon(icon)
                .label(name)
                .ghost()
                .small()
                .tab_stop(true)
                .tooltip(toolcrab_ui::tooltip::text(tooltip))
                .on_click(move |_, window, cx| {
                    show_section("audio", window, cx);
                }),
        )
    }
}

pub const OUTPUT_MUTE_ID: &str = "audio.output_mute";
pub const MIC_MUTE_ID: &str = "audio.mic_mute";

/// The audio feature's quick-strip items: the master (system output) mute and the microphone
/// mute. Each follows the model (and so outside changes, through the watcher).
pub fn quick_items(model: Entity<AudioModel>, cx: &mut App) -> Vec<QuickItem> {
    [
        (
            OUTPUT_MUTE_ID,
            toolcrab_ui::key!("audio.quick.output_mute.title"),
            QuickMute::Output,
        ),
        (
            MIC_MUTE_ID,
            toolcrab_ui::key!("audio.quick.mic_mute.title"),
            QuickMute::Microphone,
        ),
    ]
    .into_iter()
    .map(|(id, title, kind)| {
        let model = model.clone();
        let view = cx.new(|cx| QuickMuteButton::new(model, kind, cx));
        QuickItem {
            id,
            title_key: title,
            view: view.into(),
            shape: QuickShape::TOGGLE,
        }
    })
    .collect()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum QuickMute {
    Output,
    Microphone,
}

/// A quick-strip toggle for the output or the microphone mute.
struct QuickMuteButton {
    model: Entity<AudioModel>,
    kind: QuickMute,
    _model: Subscription,
}

impl QuickMuteButton {
    fn new(model: Entity<AudioModel>, kind: QuickMute, cx: &mut Context<Self>) -> Self {
        Self {
            _model: cx.observe(&model, |_, _, cx| cx.notify()),
            model,
            kind,
        }
    }
}

impl Render for QuickMuteButton {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.model.read(cx);
        let (id, icon_on, icon_off, (tooltip, muted, no_control)) = match self.kind {
            QuickMute::Output => (
                "quick-output-mute",
                Lucide::VolumeX,
                Lucide::Volume2,
                logic::mute_all_button(model.output_muted),
            ),
            QuickMute::Microphone => (
                "quick-mic-mute",
                Lucide::MicOff,
                Lucide::Mic,
                logic::mic_button(model.input_muted),
            ),
        };
        let icon = if muted { icon_on } else { icon_off };
        let handle = model.handle.clone();
        let kind = self.kind;
        let refresh = self.model.clone();
        toolcrab_ui::quick_toggle(id, icon, false, muted, tooltip)
            .disabled(no_control)
            .on_click(move |_, _, cx| {
                let result = match kind {
                    QuickMute::Output => handle.mute_all(None),
                    QuickMute::Microphone => handle.mic_mute(None),
                };
                if let Err(error) = result {
                    log::error!("{error}");
                }
                refresh.update(cx, |model, cx| model.refresh(cx));
            })
    }
}

/// A narrow row's spectrum meter, `METER_WIDTH` wide: bottom-aligned bars, low bands at the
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

/// Full height of the level indicator; its bars are 2 pt wide with 1 pt between them.
const INDICATOR_HEIGHT: f32 = 10.0;

/// Three bottom-aligned bars whose heights (shares of `INDICATOR_HEIGHT`) follow the level.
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
                .icon(Lucide::ExternalLink)
                .label(notice.open)
                .xsmall()
                .tooltip(toolcrab_ui::tooltip::text(notice.open_tooltip))
                .on_click(move |_, _, cx| ask(cx)),
        )
}

impl MixerSection {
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
        let boost_lost = app.boost_problem.is_some();
        let controllable = app.controllable;
        let reason = logic::reason_label(app).map(SharedString::from);
        let icon = app
            .key()
            .and_then(|id| self.model.read(cx).icons.get(&id).cloned().flatten());
        let slider = self.sliders.get(&key).map(|slider| slider.state.clone());
        let entity = cx.entity();

        let icon = match icon {
            Some(image) => img(image)
                .size(px(tokens::APP_ICON))
                .flex_none()
                .object_fit(ObjectFit::Contain)
                .into_any_element(),
            None => div()
                .size(px(tokens::APP_ICON))
                .flex_none()
                .into_any_element(),
        };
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

        let slider_tip = match reason.clone().filter(|_| !controllable || boost_lost) {
            Some(reason) => reason,
            None => SharedString::from(t!("audio.row.slider")),
        };
        // The mark at 100 % sits under the slider, at the middle of a 0–200 track.
        let mark = div()
            .absolute()
            .left(relative(0.5))
            .top(px(6.0))
            .w(px(1.0))
            .h(px(12.0))
            .bg(theme.muted_foreground.opacity(0.6));
        let slider = div()
            .id(SharedString::from(format!("slider-{key}")))
            .relative()
            .flex_1()
            .min_w_0()
            .child(mark)
            .when_some(slider, |this, state| {
                this.child(
                    Slider::new(&state)
                        .disabled(!controllable)
                        .when(boosted, |this| this.bg(theme.warning)),
                )
            })
            .tooltip(move |window, cx| {
                Tooltip::new(toolcrab_ui::tooltip::text(slider_tip.clone())).build(window, cx)
            });

        let percent = div()
            .w(px(PERCENT_WIDTH))
            .flex_none()
            .text_right()
            .font_family(theme.mono_font_family.clone())
            .text_size(px(tokens::TEXT_SMALL))
            .text_color(if boosted {
                theme.warning
            } else {
                theme.muted_foreground
            })
            .when(boost_lost, |this| this.line_through())
            .child(percent_text(app.volume));

        let reset_app = app.clone();
        let reset_entity = entity.clone();
        let reset = if shows_reset(app) && controllable {
            icon_button(
                SharedString::from(format!("reset-{key}")),
                Lucide::RotateCcw,
                t!("audio.row.reset"),
            )
            .on_click(move |_, _, cx| {
                reset_entity.update(cx, |this, cx| this.reset(&reset_app, cx));
            })
            .into_any_element()
        } else {
            // Keeps the other buttons in their columns.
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
                    model.app_extra_open =
                        logic::toggle_extra(model.app_extra_open.take(), &open_key, extra);
                    cx.notify();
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
        let balance = logic::row_balance_button(app, balance_open).map(|highlighted| {
            icon_button(
                SharedString::from(format!("balance-{key}")),
                balance_icon(),
                logic::row_balance_tooltip(app.balance),
            )
            .flex_none()
            .selected(highlighted)
            .on_click(toggle(AppExtra::Balance))
            .into_any_element()
        });
        let balance = balance.unwrap_or_else(empty_slot);
        // Offered here: every row keeps the slot, so the other buttons stay in their columns.
        let equalizer_offered = self.model.read(cx).handle.equalizer_offered();
        let equalizer_open = extra_open == Some(AppExtra::Equalizer);
        let equalizer = equalizer_offered.then(|| {
            logic::row_equalizer_button(app, equalizer_open).map_or_else(
                empty_slot,
                |highlighted| {
                    icon_button(
                        SharedString::from(format!("equalizer-{key}")),
                        Lucide::SlidersVertical,
                        logic::row_equalizer_tooltip(app.equalizer),
                    )
                    .flex_none()
                    .selected(highlighted)
                    .on_click(toggle(AppExtra::Equalizer))
                    .into_any_element()
                },
            )
        });

        let mute_app = app.clone();
        let mute_icon = if app.muted {
            Lucide::VolumeX
        } else {
            Lucide::Volume2
        };
        let routable = toolcrab_platform::capabilities()
            .offers(Some(toolcrab_platform::Capability::AppOutput));
        let device = (routable && controllable && app.app_id.is_some()).then(|| {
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
            icon_button(
                SharedString::from(format!("device-{key}")),
                icon,
                logic::app_device_tooltip(app.output.as_ref()),
            )
            .tab_stop(true)
            .selected(app.output.is_some() && !dim)
            .when(dim, |this| this.opacity(0.5))
            .dropdown_menu(move |menu, _, _| {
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
            })
            .into_any_element()
        });
        let device = routable.then(|| {
            device.unwrap_or_else(|| {
                div()
                    .size(px(tokens::ICON_BUTTON))
                    .flex_none()
                    .into_any_element()
            })
        });
        let mute = icon_button(
            SharedString::from(format!("mute-{key}")),
            mute_icon,
            mute_tooltip(app.muted),
        )
        .when(app.muted, |this| this.danger())
        .disabled(!controllable)
        .on_click(move |_, _, cx| {
            entity.update(cx, |this, cx| this.toggle_mute(&mute_app, cx));
        });

        // Offered here: every row keeps the slot, so the other buttons stay in their columns.
        let playback = toolcrab_platform::capabilities()
            .offers(Some(toolcrab_platform::Capability::PerAppPlayback))
            .then(|| match &app.playback {
                Some(playback) => {
                    let play_app = app.clone();
                    let play_entity = cx.entity();
                    let (icon, tooltip) = if playback.playing {
                        (Lucide::Pause, t!("media.play.pause"))
                    } else {
                        (Lucide::Play, t!("media.play.play"))
                    };
                    icon_button(SharedString::from(format!("play-{key}")), icon, tooltip)
                        .flex_none()
                        .on_click(move |_, _, cx| {
                            play_entity.update(cx, |this, cx| this.toggle_playback(&play_app, cx));
                        })
                        .into_any_element()
                }
                None => div()
                    .size(px(tokens::ICON_BUTTON))
                    .flex_none()
                    .into_any_element(),
            });

        let select_key = key.clone();
        let select_entity = cx.entity();
        let handle = order.handle(
            &SharedString::from(key.clone()),
            app.name.clone(),
            h_flex()
                .id(SharedString::from(format!("handle-{key}")))
                .flex_none()
                .gap_1()
                .items_center()
                .cursor(gpui::CursorStyle::OpenHand)
                .child(order.grip(&SharedString::from(key.clone()), cx))
                .child(icon)
                .child(name),
        );
        let row = tracking_press(div().id(SharedString::from(format!("row-{key}"))), cx)
            .flex()
            .h(px(row_height(layout)))
            .flex_none()
            .px_1()
            .rounded(px(tokens::RADIUS_CONTROL))
            .when(selected, |this| this.bg(theme.accent))
            .when(!controllable, |this| this.opacity(0.5))
            .on_click(move |_, window, cx| {
                select_entity.update(cx, |this, cx| {
                    this.selected = Some(select_key.clone());
                    window.focus(&this.focus, cx);
                    cx.notify();
                });
            })
            .relative();
        let buttons = h_flex()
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
mod tests {
    use super::*;
    use gpui::{Action, KeyContext, Keymap, Keystroke};

    fn winner(keys: &'static str) -> String {
        let keymap = Keymap::new(key_bindings());
        let stack = [
            KeyContext::parse("TrayPopover").unwrap(),
            KeyContext::parse(CONTEXT).unwrap(),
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
}
