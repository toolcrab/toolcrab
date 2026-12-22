//! The tray icon with its right-click menu and the global hotkeys: a left click or the "open"
//! hotkey (`[general] hotkey`) toggles the popover on the section shown last, a feature's
//! hotkey (`FeatureUi::hotkey`) on its section, the island's hotkey opens the island. All
//! hotkeys are registered at once (`register_hotkeys`): those of the features that run (where
//! the desktop assigns the keys, of all it can run: `keeps_hotkey`), then "open"; again after a
//! change of one or of what runs (`rebind_hotkeys`). Their handle, texts and latest status live
//! in `toolcrab_ui::hotkeys`. The icon shows the features' marks (`FeatureUi::tray_mark`): a
//! recording always, a running timer and keep awake where `[island] activities_in` puts them
//! (`shown_marks`).

use std::rc::Rc;
use std::time::Duration;

use futures::StreamExt;
use futures::channel::mpsc;
use gpui::{App, Global, Subscription};
use serde_json::json;
use toolcrab_core::Settings;
use toolcrab_core::setting::{Kind, SettingSpec};
use toolcrab_platform::{
    Capabilities, Capability, Hotkey, HotkeyBinding, HotkeyEvent, HotkeyRequest, HotkeysState,
    HotkeysStatus, ScreenRect, TrayButton, TrayClick, TrayEvent, TrayMark, TrayMenuItem,
};
use toolcrab_ui::feature::UiRegistry;
use toolcrab_ui::{Presentation, t};

use crate::settings_window::SettingsPage;
use crate::{island, launcher_window, main_window, popover, settings};

/// What happened on the tray icon or the hotkeys.
enum AppEvent {
    Tray(TrayEvent),
    /// A press of the "open" hotkey (id `open`), the island's (`island`) or a feature's (its
    /// id: its section).
    Hotkeys(HotkeyEvent),
    /// The capabilities changed while running.
    Capabilities,
}

/// The id of the hotkey that toggles the popover as a tray click does.
pub const OPEN: &str = "open";
const ISLAND: &str = toolcrab_island::ID;

pub(crate) const SECTION: &str = "general";
pub(crate) const KEY: &str = "hotkey";

const MENU_OPEN: &str = "open";
const MENU_SETTINGS: &str = "settings";
const MENU_QUIT: &str = "quit";

/// `[general] hotkey` for the settings registry; read at start. The default is the OS's
/// (`OsWords::open_hotkey`).
pub fn setting() -> SettingSpec {
    toolcrab_ui::hotkeys::when_applied(SettingSpec::new(
        SECTION,
        KEY,
        "Hotkey",
        Kind::Text {
            check: Some(|text| Hotkey::parse(text).map(|_| ())),
        },
        json!(toolcrab_ui::i18n::words().open_hotkey),
        toolcrab_ui::hotkey_setting_description!(
            "Opens or closes the Toolcrab panel from any app, as a click on its tray icon does, \
             such as \"ctrl+opt+cmd+t\"; empty for none."
        ),
    )
    .page("General"))
}

/// `[general] hotkey`; missing or not text, the OS's default.
pub fn open_hotkey(settings: &Settings) -> String {
    settings
        .other
        .get(SECTION)
        .and_then(|section| section.get(KEY))
        .and_then(|value| value.as_str())
        .unwrap_or(toolcrab_ui::i18n::words().open_hotkey)
        .to_string()
}

/// The tray icon's menu. `with_open` adds an entry that toggles the popover as a click does, for
/// a tray whose clicks do not reach the app (`toolcrab_platform::tray_reports_clicks`); a
/// working "open" hotkey (`open_key`, as shown) adds it too, with the key in its title.
fn tray_menu(with_open: bool, open_key: Option<&str>) -> Vec<TrayMenuItem> {
    let open = (with_open || open_key.is_some()).then(|| TrayMenuItem::Action {
        id: MENU_OPEN.into(),
        title: match open_key {
            Some(key) => format!("{} ({key})", t!("menus.app.open")),
            None => t!("menus.app.open"),
        },
    });
    open.into_iter()
        .chain([
            TrayMenuItem::Action {
                id: MENU_SETTINGS.into(),
                title: t!("menus.app.settings"),
            },
            TrayMenuItem::Separator,
            TrayMenuItem::Action {
                id: MENU_QUIT.into(),
                title: t!("menus.app.quit"),
            },
        ])
        .collect()
}

/// The menu for this system's tray, with the "open" hotkey as it works now.
fn this_tray_menu(cx: &App) -> Vec<TrayMenuItem> {
    let open_key = open_key(
        toolcrab_ui::hotkeys::status(cx),
        &open_hotkey(settings::get(cx)),
    );
    tray_menu(
        !toolcrab_platform::tray_reports_clicks(),
        open_key.as_deref(),
    )
}

/// The "open" hotkey as the menu shows it: the key the desktop assigned, else `configured`
/// once registered; `None` while it does not work. On macOS, where the hotkeys' status never
/// changes, the menu's layout stays as created.
fn open_key(status: Option<&HotkeysStatus>, configured: &str) -> Option<String> {
    let status = status.filter(|status| status.state == HotkeysState::Ready)?;
    match status.binding(OPEN) {
        HotkeyBinding::Active { shown: Some(shown) } => Some(shown.clone()),
        HotkeyBinding::Active { shown: None } => {
            Some(configured.trim().to_string()).filter(|key| !key.is_empty())
        }
        HotkeyBinding::Unassigned | HotkeyBinding::Failed { .. } => None,
    }
}

/// Sets the tray menu again: in the current language (after a change of it) and with the
/// "open" hotkey as it works now.
pub fn retitle(cx: &App) {
    if let Some(tray) = cx.try_global::<TrayIcon>()
        && let Err(error) = tray.tray.retitle(&this_tray_menu(cx))
    {
        log::warn!("tray menu: {error:#}");
    }
}

/// Whether the tray icon was created.
pub fn has_icon(cx: &App) -> bool {
    cx.has_global::<TrayIcon>()
}

/// How long a login start waits for a tray icon that comes late (a watcher or panel that
/// starts after Toolcrab, created by `capabilities_changed`) before it opens the main window.
const LATE_ICON: Duration = Duration::from_secs(10);

/// At a login start: opens the main window when there is still no tray icon `LATE_ICON` after
/// the start (stock GNOME without the AppIndicator extension), so the start shows something.
pub fn open_window_without_icon(cx: &mut App) {
    open_unless_icon(LATE_ICON, has_icon, main_window::raise_or_open, cx);
}

/// Runs `open` after `wait` unless `icon` says the tray icon is there by then (or was at once).
fn open_unless_icon(wait: Duration, icon: fn(&App) -> bool, open: fn(&mut App), cx: &mut App) {
    if icon(cx) {
        return;
    }
    cx.spawn(async move |cx| {
        cx.background_executor().timer(wait).await;
        cx.update(|cx| {
            if !icon(cx) {
                log::info!("no tray icon: the login start opens the main window");
                open(cx);
            }
        });
    })
    .detach();
}

/// Registers the hotkeys, creates the tray icon (with its menu) where the session has one and
/// starts a foreground task that toggles the popover on a left click or the "open" hotkey
/// (last section shown) or a feature's hotkey press (its section, unless `feature_hotkey` handles
/// the press). A tray that cannot be created is reported in
/// one line and the app runs with its main window. `seen`: the capabilities read before the
/// features started; a change since is caught up with.
pub fn start(seen: Capabilities, cx: &mut App) {
    // The tray and hotkey callbacks run inside OS event handling (or the tray's own thread),
    // where GPUI's `cx` is not available, so they travel to a GPUI task through a channel.
    let (sender, mut events) = mpsc::unbounded::<AppEvent>();
    cx.set_global(HotkeyEvents(sender.clone()));
    bind_hotkeys(cx);
    // Without a tray the app runs with its main window (which every start opens) and hotkeys.
    if toolcrab_platform::capabilities().tray.usable() {
        create_icon(cx);
    }
    let changed = sender.clone();
    toolcrab_platform::on_capabilities_changed(
        seen,
        Box::new(move || {
            let _ = changed.unbounded_send(AppEvent::Capabilities);
        }),
    );

    cx.spawn(async move |cx| {
        while let Some(event) = events.next().await {
            let (anchor, wanted) = match event {
                AppEvent::Capabilities => {
                    cx.update(capabilities_changed);
                    continue;
                }
                AppEvent::Tray(TrayEvent::Click(click)) if click.button == TrayButton::Left => {
                    (click_frame(click), None)
                }
                AppEvent::Tray(TrayEvent::Click(_)) => continue,
                AppEvent::Tray(TrayEvent::MenuOpened) => {
                    cx.update(island::close_other_panels);
                    continue;
                }
                AppEvent::Hotkeys(HotkeyEvent::Pressed(id))
                    if !cx.update(|cx| {
                        press_acts(id, |id| toolcrab_ui::host::is_running(cx, id))
                    }) =>
                {
                    continue;
                }
                AppEvent::Hotkeys(HotkeyEvent::Pressed(ISLAND)) => {
                    cx.update(island::hotkey);
                    continue;
                }
                AppEvent::Hotkeys(HotkeyEvent::Changed(status)) => {
                    cx.update(|cx| {
                        let previous = toolcrab_ui::hotkeys::status(cx).cloned();
                        let texts = toolcrab_ui::hotkeys::bound(cx).to_vec();
                        report(previous.as_ref(), &status, &texts, cx);
                        toolcrab_ui::hotkeys::set_status(cx, status);
                        retitle(cx);
                        cx.refresh_windows();
                    });
                    continue;
                }
                AppEvent::Tray(TrayEvent::Menu(id)) => {
                    cx.update(|cx| match id.as_str() {
                        MENU_OPEN => popover::toggle_app(tray_anchor(cx), None, cx),
                        MENU_SETTINGS => main_window::show_settings(SettingsPage::GENERAL, cx),
                        MENU_QUIT => cx.quit(),
                        _ => {}
                    });
                    continue;
                }
                AppEvent::Hotkeys(HotkeyEvent::Pressed(OPEN)) => {
                    (cx.update(|cx| tray_anchor(cx)), None)
                }
                AppEvent::Hotkeys(HotkeyEvent::Pressed(section)) => {
                    if cx.update(|cx| feature_hotkey(section, cx)) {
                        continue;
                    }
                    (cx.update(|cx| tray_anchor(cx)), Some(section))
                }
            };
            cx.update(|cx| popover::toggle_app(anchor, wanted, cx));
        }
    })
    .detach();
}

fn create_icon(cx: &mut App) {
    let sender = cx.global::<HotkeyEvents>().0.clone();
    let created = toolcrab_platform::create_tray(
        this_tray_menu(cx),
        Box::new(move |event| {
            let _ = sender.unbounded_send(AppEvent::Tray(event));
        }),
    );
    match created {
        Ok(tray) => {
            cx.set_global(TrayIcon {
                tray,
                marks: Vec::new(),
                _follow: Vec::new(),
            });
            follow_marks(cx);
        }
        Err(error) => log::error!("no tray icon: {error:#}"),
    }
}

/// Catches up with capabilities that came or went after the start (a session bus that answered
/// late): the features, the tray icon and the hotkeys follow them.
fn capabilities_changed(cx: &mut App) {
    let now = toolcrab_platform::capabilities();
    log::info!(
        "capabilities changed: {}",
        crate::app_log::capabilities_line(&now.entries())
    );
    crate::features::capabilities_changed(cx);
    let (icon, hotkeys) = catch_up(
        &now,
        has_icon(cx),
        toolcrab_ui::hotkeys::status(cx).is_some(),
    );
    if icon {
        create_icon(cx);
    }
    if hotkeys {
        bind_hotkeys(cx);
    }
    cx.refresh_windows();
}

/// What a change of the capabilities to `now` adds: (the tray icon, the hotkeys' registration),
/// each only when offered and not there yet. By what is there, not by what the capabilities
/// were: the start may have read the change already, and a second registration of desktop
/// assigned keys would ask the user again.
fn catch_up(now: &Capabilities, has_icon: bool, hotkeys_registered: bool) -> (bool, bool) {
    (
        now.tray.usable() && !has_icon,
        now.global_hotkeys.usable() && !hotkeys_registered,
    )
}

/// Where the hotkeys report their events, for each registration.
struct HotkeyEvents(mpsc::UnboundedSender<AppEvent>);

impl Global for HotkeyEvents {}

/// Registers the app's hotkeys again as the settings and the running features give them now,
/// after a change of a hotkey setting (`Host::rebind_hotkeys`) or of what runs. Where the
/// desktop assigns the keys, only at start: a new desktop session would ask the user again.
/// Not while a row records a combination: it registers them when it ends.
pub fn rebind_hotkeys(cx: &mut App) {
    if toolcrab_ui::i18n::words().desktop_assigns_hotkeys
        || !cx.has_global::<HotkeyEvents>()
        || toolcrab_ui::hotkeys::recording(cx)
    {
        return;
    }
    bind_hotkeys(cx);
    retitle(cx);
}

/// Registers the hotkeys the settings give, in place of those registered before, and records
/// for each one what kept it from registering: a duplicate at once, a taken one by the status.
fn bind_hotkeys(cx: &mut App) {
    let desktop_assigns = toolcrab_ui::i18n::words().desktop_assigns_hotkeys;
    let texts = hotkey_set(
        open_hotkey(settings::get(cx)),
        island::island_settings(cx).hotkey,
        cx.global::<UiRegistry>()
            .iter()
            .filter_map(|ui| ui.hotkey(cx).map(|text| (ui.id(), text)))
            .collect(),
        |id| {
            keeps_hotkey(
                desktop_assigns,
                toolcrab_platform::capabilities().offers(crate::features::needs(id)),
                toolcrab_ui::host::is_running(cx, id),
            )
        },
    );
    let duplicates = duplicates(&texts, |id| {
        press_acts(id, |id| toolcrab_ui::host::is_running(cx, id))
    });
    for (id, text) in &texts {
        let duplicate = duplicates.contains(id);
        if duplicate {
            log::warn!("no {id} hotkey: another Toolcrab hotkey has it");
        }
        let problem = duplicate.then_some(toolcrab_ui::hotkeys::HotkeyProblem::Duplicate);
        toolcrab_ui::hotkeys::set_problem(cx, id, text, problem);
    }
    for (owner, _) in toolcrab_ui::hotkeys::SETTINGS {
        if !texts.iter().any(|(id, _)| *id == owner) {
            toolcrab_ui::hotkeys::set_problem(cx, owner, "", None);
        }
    }
    toolcrab_ui::hotkeys::set_bound(cx, texts.clone());
    if !toolcrab_platform::capabilities().offers(Some(Capability::GlobalHotkeys)) {
        return;
    }
    let previous = toolcrab_ui::hotkeys::status(cx).cloned();
    // The OS refuses a combination still registered, even by this app: the old keys go first.
    toolcrab_ui::hotkeys::unregister(cx);
    let sender = cx.global::<HotkeyEvents>().0.clone();
    let hotkeys = toolcrab_platform::register_hotkeys(
        crate::APP_ID,
        requests(&texts, &duplicates),
        Box::new(move |event| {
            let _ = sender.unbounded_send(AppEvent::Hotkeys(event));
        }),
    );
    let status = hotkeys.status();
    log::info!("{}", hotkeys_summary(&texts, &duplicates, &status));
    report(previous.as_ref(), &status, &texts, cx);
    toolcrab_ui::hotkeys::set_registered(cx, hotkeys, status);
}

/// The requests for `texts`, a duplicate asking for no key.
fn requests(texts: &[(&'static str, String)], duplicates: &[&'static str]) -> Vec<HotkeyRequest> {
    texts
        .iter()
        .map(|(id, text)| request(id, if duplicates.contains(id) { "" } else { text }))
        .collect()
}

/// The log line counting what became of `texts`: active always, then each other outcome that
/// occurs. `unbound`: a key was asked for but the desktop gave none (yet). No key texts.
fn hotkeys_summary(
    texts: &[(&'static str, String)],
    duplicates: &[&'static str],
    status: &HotkeysStatus,
) -> String {
    const OUTCOMES: [&str; 6] = [
        "active",
        "not set",
        "invalid",
        "unbound",
        "failed",
        "duplicate",
    ];
    let mut counts = [0usize; OUTCOMES.len()];
    for (id, text) in texts {
        let outcome = if duplicates.contains(id) {
            5
        } else {
            match (status.binding(id), Hotkey::parse(text)) {
                (HotkeyBinding::Active { .. }, _) => 0,
                (HotkeyBinding::Failed { .. }, _) => 4,
                (HotkeyBinding::Unassigned, Ok(None)) => 1,
                (HotkeyBinding::Unassigned, Err(_)) => 2,
                (HotkeyBinding::Unassigned, Ok(Some(_))) => 3,
            }
        };
        counts[outcome] += 1;
    }
    let parts: Vec<String> = OUTCOMES
        .iter()
        .zip(counts)
        .enumerate()
        .filter(|(i, (_, count))| *i == 0 || *count > 0)
        .map(|(_, (name, count))| format!("{count} {name}"))
        .collect();
    format!("hotkeys: {}", parts.join(", "))
}

/// Where a popover opened by `click` goes under: the icon's frame, else the reported point
/// where it is usable (`click_anchor`), else nowhere (`layout::place` picks a corner). Main
/// thread.
fn click_frame(click: TrayClick) -> Option<ScreenRect> {
    click.anchor.or_else(|| {
        let (x, y) = click.point?;
        toolcrab_platform::click_anchor(x, y, &toolcrab_platform::displays())
    })
}

/// Lets the feature of hotkey `id` handle its press (`FeatureUi::hotkey_action`), or toggles the
/// launcher window for one that opens there (`FeatureUi::hotkey_opens`); `false` when the popover
/// is to open, or no feature has that id.
pub(crate) fn feature_hotkey(id: &str, cx: &mut App) -> bool {
    let ui = cx.global::<UiRegistry>().get(id).cloned();
    let Some(ui) = ui else { return false };
    if ui.hotkey_action(cx) {
        return true;
    }
    let centre = ui.hotkey_opens() == Presentation::Centre;
    if centre {
        launcher_window::toggle(cx);
    }
    centre
}

/// The tray icon, for placing the popover under it without a click, with the marks it shows.
struct TrayIcon {
    tray: Box<dyn toolcrab_platform::Tray>,
    marks: Vec<TrayMark>,
    /// Re-reads the marks when a feature's may have changed (`follow_marks`).
    _follow: Vec<Subscription>,
}

impl Global for TrayIcon {}

/// Shows the features' marks now (`shown_marks`) on the tray icon, when they changed; nothing
/// without a tray.
pub(crate) fn update_mark(cx: &mut App) {
    if !cx.has_global::<TrayIcon>() {
        return;
    }
    let settings = island::island_settings(cx);
    let activities = activities_on_tray(&settings, toolcrab_ui::host::is_running(cx, ISLAND));
    let uis = cx.global::<UiRegistry>().clone();
    let marks = shown_marks(
        uis.iter()
            .filter(|ui| toolcrab_ui::host::is_running(cx, ui.id()))
            .filter_map(|ui| ui.tray_mark(cx))
            .chain(attention_mark(
                settings.tray_attention,
                crate::attention::told_tone(cx),
            )),
        activities,
    );
    let tray = cx.global_mut::<TrayIcon>();
    if marks != tray.marks {
        tray.tray.set_marks(&marks);
        tray.marks = marks;
    }
}

/// Updates the tray marks now and on every feature's `observe_quick` change.
fn follow_marks(cx: &mut App) {
    let uis = cx.global::<UiRegistry>().clone();
    let follow = uis
        .iter()
        .filter_map(|ui| ui.observe_quick(Rc::new(update_mark), cx))
        .collect();
    if cx.has_global::<TrayIcon>() {
        cx.global_mut::<TrayIcon>()._follow = follow;
    }
    update_mark(cx);
}

/// Whether the tray icon shows the activities (timer, keep awake): they are on, and either the
/// settings put them in the tray or there is no island to show them.
fn activities_on_tray(settings: &toolcrab_island::IslandSettings, island_running: bool) -> bool {
    settings.show_activities && (!settings.activities_in_island() || !island_running)
}

/// The tray's mark for the highest tone of the visible attention items, with `[island]
/// tray_attention` `on`; none without items or with it off.
fn attention_mark(on: bool, highest: Option<crate::attention::Tone>) -> Option<TrayMark> {
    use crate::attention::Tone;
    match highest.filter(|_| on)? {
        Tone::Info => Some(TrayMark::Info),
        Tone::Warning => Some(TrayMark::Warning),
        Tone::Error => Some(TrayMark::Error),
    }
}

/// The marks the tray icon shows out of `marks` (the features' and the attention's): the
/// recording, then an error or a warning, then the timer, then keep awake (these two only with
/// `activities`), then information, which never hides an activity. Where the icon has room for
/// one mark, the first shows.
fn shown_marks(marks: impl IntoIterator<Item = TrayMark>, activities: bool) -> Vec<TrayMark> {
    let rank = |mark: &TrayMark| match mark {
        TrayMark::Recording => 0,
        TrayMark::Error | TrayMark::Warning => 1,
        TrayMark::Timer(_) => 2,
        TrayMark::Awake => 3,
        TrayMark::Info => 4,
    };
    let mut shown: Vec<TrayMark> = marks
        .into_iter()
        .filter(|mark| activities || !matches!(mark, TrayMark::Timer(_) | TrayMark::Awake))
        .collect();
    shown.sort_by_key(rank);
    shown
}

/// The tray icon's frame, for placing a popover opened without a click under it; `None` with
/// the icon hidden (full menu bar), no tray, or a system that gives no position.
pub fn tray_anchor(cx: &App) -> Option<ScreenRect> {
    cx.try_global::<TrayIcon>()
        .and_then(|tray| tray.tray.anchor())
}

/// Whether a hotkey owner is in the bound set. Where the desktop assigns the keys it forgets the
/// ids left out of a bind and the set is bound only at start, so every feature this session
/// can run keeps its hotkey there (`press_acts` ignores a stopped one's press); elsewhere only
/// a running feature has one.
fn keeps_hotkey(desktop_assigns: bool, offered: bool, running: bool) -> bool {
    if desktop_assigns { offered } else { running }
}

/// Whether a press of hotkey `id` acts: "open" always, a feature's only while it runs (a
/// desktop-assigned hotkey of a stopped feature stays bound, and a press may be queued before
/// a rebind).
fn press_acts(id: &str, runs: impl Fn(&str) -> bool) -> bool {
    id == OPEN || runs(id)
}

/// The app's hotkeys with the texts the settings give: the island's and each feature's that has
/// one, of the features that keep theirs (`keeps`: by id, `keeps_hotkey`), then "open" always
/// (it needs nothing else; last, so a feature keeps a combination both have). A desktop that
/// assigns the keys forgets those of ids left out.
fn hotkey_set(
    open: String,
    island: String,
    features: Vec<(&'static str, String)>,
    keeps: impl Fn(&str) -> bool,
) -> Vec<(&'static str, String)> {
    let kept = std::iter::once((ISLAND, island))
        .chain(features)
        .filter(|(id, _)| keeps(id));
    kept.chain(std::iter::once((OPEN, open))).collect()
}

/// The ids in `texts`, in their order, whose combination another one keeps (parsed, so
/// differently written texts of one combination clash; `Hotkey::overlaps`): one whose press
/// `acts` (`press_acts`) keeps it before one whose press does not, otherwise the earlier one
/// does. No text and a bad one clash with none.
fn duplicates(texts: &[(&'static str, String)], acts: impl Fn(&str) -> bool) -> Vec<&'static str> {
    let (acting, idle): (Vec<_>, Vec<_>) = texts.iter().partition(|(id, _)| acts(id));
    let mut seen = Vec::new();
    let mut later = Vec::new();
    for (id, text) in acting.into_iter().chain(idle) {
        let Ok(Some(hotkey)) = Hotkey::parse(text) else {
            continue;
        };
        if seen
            .iter()
            .any(|earlier: &Hotkey| earlier.overlaps(&hotkey))
        {
            later.push(*id);
        } else {
            seen.push(hotkey);
        }
    }
    texts
        .iter()
        .map(|(id, _)| *id)
        .filter(|id| later.contains(id))
        .collect()
}

/// The request for hotkey `id` with settings text `text`: an empty text asks for no key, a bad
/// one is reported in one line and asks for none either (the desktop may still let the user
/// pick one).
fn request(id: &'static str, text: &str) -> HotkeyRequest {
    // The parse problem quotes the setting's text, so it is not logged.
    let preferred = Hotkey::parse(text).unwrap_or_else(|_| {
        log::warn!("no {id} hotkey: its setting is not a key combination");
        None
    });
    HotkeyRequest {
        id,
        description: description(id),
        preferred,
    }
}

/// What pressing hotkey `id` does, for the desktop's list of shortcuts.
fn description(id: &str) -> String {
    if id == OPEN {
        t!("menus.app.open")
    } else {
        t!(&format!("features.{id}.name"))
    }
}

/// Says in one line each what keeps hotkeys from working and was not said for `previous`; a
/// taken one also goes to the Settings page.
fn report(
    previous: Option<&HotkeysStatus>,
    status: &HotkeysStatus,
    texts: &[(&'static str, String)],
    cx: &mut App,
) {
    for line in new_problems(previous, status, texts) {
        log::warn!("{line}");
    }
    for (id, text) in texts {
        if let HotkeyBinding::Failed { taken: true, .. } = status.binding(id) {
            let taken = Some(toolcrab_ui::hotkeys::HotkeyProblem::Taken);
            toolcrab_ui::hotkeys::set_problem(cx, id, text, taken);
        }
    }
}

/// The log lines for what keeps `status`'s hotkeys from working, leaving out what `previous`
/// (the status reported before) already had: a status arrives both read and as a change.
fn new_problems(
    previous: Option<&HotkeysStatus>,
    status: &HotkeysStatus,
    texts: &[(&'static str, String)],
) -> Vec<String> {
    let mut lines = Vec::new();
    if previous.map(|previous| &previous.state) != Some(&status.state)
        && let Some(problem) = state_problem(&status.state)
    {
        lines.push(format!("no hotkeys: {problem}"));
    }
    for (id, _) in texts {
        let binding = status.binding(id);
        if let HotkeyBinding::Failed { message, .. } = binding
            && previous.map(|previous| previous.binding(id)) != Some(binding)
        {
            lines.push(format!("no {id} hotkey: {message}"));
        }
    }
    lines
}

/// Why no hotkey works in `state`; `None` while they do or may.
fn state_problem(state: &HotkeysState) -> Option<String> {
    match state {
        HotkeysState::Pending | HotkeysState::Ready => None,
        HotkeysState::Cancelled => Some("the desktop's shortcut dialog was dismissed".into()),
        HotkeysState::DesktopFileMissing => Some(format!(
            "the desktop binds keys only for apps in its apps menu ({}.desktop); \
             \"Set up…\" at a hotkey in Settings adds Toolcrab there",
            crate::APP_ID
        )),
        HotkeysState::Unsupported => Some("the desktop offers no global shortcuts".into()),
        HotkeysState::Failed(message) => Some(message.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use toolcrab_core::Registry;

    mod login_window {
        use gpui::TestAppContext;

        use super::*;

        #[derive(Default)]
        struct Fake {
            icon: bool,
            opened: u32,
        }

        impl Global for Fake {}

        fn icon(cx: &App) -> bool {
            cx.global::<Fake>().icon
        }

        fn open(cx: &mut App) {
            cx.global_mut::<Fake>().opened += 1;
        }

        const WAIT: Duration = Duration::from_secs(10);

        fn start(icon_at_once: bool, cx: &mut TestAppContext) {
            cx.update(|cx| {
                cx.set_global(Fake {
                    icon: icon_at_once,
                    opened: 0,
                });
                open_unless_icon(WAIT, icon, open, cx);
            });
        }

        fn after(elapsed: Duration, cx: &mut TestAppContext) -> u32 {
            cx.executor().advance_clock(elapsed);
            cx.run_until_parked();
            cx.update(|cx| cx.global::<Fake>().opened)
        }

        #[gpui::test]
        fn no_icon_opens_the_window_once_the_wait_is_over(cx: &mut TestAppContext) {
            start(false, cx);
            assert_eq!(after(Duration::ZERO, cx), 0, "not at once");
            assert_eq!(after(WAIT - Duration::from_millis(1), cx), 0, "not before");
            assert_eq!(after(Duration::from_millis(1), cx), 1, "at the end");
            assert_eq!(after(WAIT * 3, cx), 1, "once");
        }

        #[gpui::test]
        fn an_icon_at_the_start_opens_nothing(cx: &mut TestAppContext) {
            start(true, cx);
            assert_eq!(after(WAIT * 2, cx), 0);
        }

        #[gpui::test]
        fn an_icon_that_comes_late_opens_nothing(cx: &mut TestAppContext) {
            start(false, cx);
            assert_eq!(after(WAIT / 2, cx), 0);
            cx.update(|cx| cx.global_mut::<Fake>().icon = true);
            assert_eq!(after(WAIT, cx), 0, "the late watcher's icon counts");
        }
    }

    #[test]
    fn a_change_adds_only_what_is_offered_and_not_there_yet() {
        let none = Capabilities::NONE;
        let all = Capabilities::ALL;
        assert_eq!(
            catch_up(&none, false, false),
            (false, false),
            "nothing offered"
        );
        assert_eq!(catch_up(&all, false, false), (true, true), "both came late");
        assert_eq!(
            catch_up(&all, true, true),
            (false, false),
            "the start read the change already, or it is told twice"
        );
        assert_eq!(catch_up(&all, true, false), (false, true));
        assert_eq!(catch_up(&all, false, true), (true, false));
        let limited = none
            .with(Capability::Tray, toolcrab_platform::Support::Limited("x"))
            .with(
                Capability::GlobalHotkeys,
                toolcrab_platform::Support::Limited("x"),
            );
        assert_eq!(
            catch_up(&limited, false, false),
            (true, true),
            "limited still counts"
        );
    }

    /// `super::duplicates` with every owner running, as on macOS and Windows, where a stopped
    /// one is not in the set.
    fn duplicates(texts: &[(&'static str, String)]) -> Vec<&'static str> {
        super::duplicates(texts, |_| true)
    }

    fn settings_item(id: &str, title: &str) -> TrayMenuItem {
        TrayMenuItem::Action {
            id: id.into(),
            title: title.into(),
        }
    }

    #[test]
    fn tray_menu_has_settings_separator_quit() {
        let menu = tray_menu(false, None);
        assert_eq!(
            toolcrab_platform::menu_choice(&menu, 0),
            Some(MENU_SETTINGS)
        );
        assert_eq!(menu[1], TrayMenuItem::Separator);
        assert_eq!(toolcrab_platform::menu_choice(&menu, 2), Some(MENU_QUIT));
        assert_eq!(menu.len(), 3);
        assert_eq!(menu[0], settings_item(MENU_SETTINGS, "Settings…"));
        assert_eq!(menu[2], settings_item(MENU_QUIT, "Quit Toolcrab"));
        assert!(
            toolcrab_platform::same_menu_layout(&menu, &tray_menu(false, None)),
            "a new language only retitles"
        );
    }

    #[test]
    fn a_tray_without_clicks_opens_the_app_from_its_first_entry() {
        let menu = tray_menu(true, None);
        assert_eq!(menu[0], settings_item(MENU_OPEN, "Open Toolcrab"));
        assert_eq!(
            menu[1..],
            tray_menu(false, None)[..],
            "the rest stays as it is"
        );
        assert!(toolcrab_platform::same_menu_layout(
            &menu,
            &tray_menu(true, None)
        ));
        assert!(
            !toolcrab_platform::same_menu_layout(&menu, &tray_menu(false, None)),
            "the two menus are not retitles of each other"
        );
    }

    #[test]
    fn a_working_open_hotkey_is_shown_in_the_open_entry() {
        let menu = tray_menu(true, Some("Shift+Super+T"));
        assert_eq!(
            menu[0],
            settings_item(MENU_OPEN, "Open Toolcrab (Shift+Super+T)")
        );
        assert!(
            toolcrab_platform::same_menu_layout(&menu, &tray_menu(true, None)),
            "a key assigned later only retitles"
        );
        let clicks = tray_menu(false, Some("cmd+shift+t"));
        assert_eq!(
            clicks[0],
            settings_item(MENU_OPEN, "Open Toolcrab (cmd+shift+t)"),
            "a tray whose clicks arrive gets the entry only to show the key"
        );
        assert_eq!(clicks[1..], tray_menu(false, None)[..]);
    }

    #[test]
    fn the_menu_shows_the_open_key_only_while_it_works() {
        let ready = |binding| HotkeysStatus {
            state: HotkeysState::Ready,
            bindings: vec![(ISLAND, HotkeyBinding::Unassigned), (OPEN, binding)],
        };
        let desktop = ready(HotkeyBinding::Active {
            shown: Some("Shift+Super+T".into()),
        });
        assert_eq!(
            open_key(Some(&desktop), "ctrl+opt+cmd+t").as_deref(),
            Some("Shift+Super+T"),
            "the desktop's key wins over the configured one"
        );
        let asked = ready(HotkeyBinding::Active { shown: None });
        assert_eq!(
            open_key(Some(&asked), " cmd+shift+t ").as_deref(),
            Some("cmd+shift+t")
        );
        assert_eq!(open_key(Some(&asked), "  "), None);
        assert_eq!(
            open_key(Some(&ready(HotkeyBinding::Unassigned)), "cmd+t"),
            None
        );
        let taken = ready(HotkeyBinding::Failed {
            message: "taken".into(),
            taken: true,
        });
        assert_eq!(open_key(Some(&taken), "cmd+shift+t"), None);
        for state in [
            HotkeysState::Pending,
            HotkeysState::Cancelled,
            HotkeysState::Failed("no bus".into()),
        ] {
            let stopped = HotkeysStatus {
                state,
                ..desktop.clone()
            };
            assert_eq!(open_key(Some(&stopped), "cmd+shift+t"), None, "{stopped:?}");
        }
        assert_eq!(open_key(None, "cmd+shift+t"), None, "none registered");
        assert_eq!(
            open_key(
                Some(&HotkeysStatus {
                    state: HotkeysState::Ready,
                    bindings: Vec::new()
                }),
                "cmd+t"
            ),
            None,
            "an \"open\" the status does not know"
        );
    }

    #[test]
    fn the_hotkey_set_has_the_island_and_the_features_of_what_runs_then_open() {
        let features = vec![
            ("clipboard", "cmd+shift+v".into()),
            ("audio", String::new()),
        ];
        assert_eq!(
            hotkey_set(
                "super+shift+t".into(),
                "ctrl+opt+cmd+i".into(),
                features.clone(),
                |_| true
            ),
            [
                (ISLAND, "ctrl+opt+cmd+i".to_string()),
                ("clipboard", "cmd+shift+v".into()),
                ("audio", String::new()),
                (OPEN, "super+shift+t".into()),
            ],
            "an empty text keeps its id: the desktop may let the user pick a key"
        );
        assert_eq!(
            hotkey_set(String::new(), String::new(), features.clone(), |id| id
                != ISLAND),
            [
                ("clipboard", "cmd+shift+v".to_string()),
                ("audio", String::new()),
                (OPEN, String::new()),
            ]
        );
        assert_eq!(
            hotkey_set(String::new(), "ctrl+opt+cmd+i".into(), features, |id| id
                == "audio"),
            [("audio", String::new()), (OPEN, String::new())]
        );
        assert_eq!(
            hotkey_set("f5".into(), String::new(), Vec::new(), |_| false),
            [(OPEN, "f5".to_string())],
            "open needs nothing that may be missing"
        );
    }

    fn texts(set: &[(&'static str, &str)]) -> Vec<(&'static str, String)> {
        set.iter()
            .map(|(id, text)| (*id, text.to_string()))
            .collect()
    }

    #[test]
    fn the_same_double_tap_on_two_owners_is_a_duplicate_and_other_ones_are_not() {
        assert_eq!(
            duplicates(&texts(&[
                (ISLAND, "opt+opt"),
                ("dictation", "alt+option"),
                ("clipboard", "ctrl+ctrl"),
                (OPEN, "opt+space"),
            ])),
            ["dictation"],
            "Option twice however written; Control twice and Option+Space differ"
        );
        assert!(
            duplicates(&texts(&[
                (ISLAND, "opt+opt"),
                ("dictation", "shift+shift"),
                ("clipboard", "cmd+cmd"),
                (OPEN, "opt+ctrl"),
            ]))
            .is_empty()
        );
        let requests = requests(
            &texts(&[(ISLAND, "ctrl+ctrl"), ("dictation", "ctrl+ctrl")]),
            &["dictation"],
        );
        assert!(requests[0].preferred.is_some());
        assert_eq!(requests[1].preferred, None, "the duplicate asks for no key");
    }

    #[test]
    fn a_sided_double_tap_clashes_with_its_side_and_either_side_not_with_the_other_side() {
        assert_eq!(
            duplicates(&texts(&[
                (ISLAND, "left_cmd+left_cmd"),
                ("dictation", "right_cmd+right_cmd"),
                ("clipboard", "right_command+right_cmd"),
                (OPEN, "cmd+cmd"),
            ])),
            ["clipboard", OPEN],
            "left and right differ; right again and either side clash"
        );
        assert_eq!(
            duplicates(&texts(&[
                (ISLAND, "opt+opt"),
                ("dictation", "right_opt+right_opt"),
                ("clipboard", "left_alt+left_alt"),
            ])),
            ["dictation", "clipboard"],
            "either side first: both sides clash with it"
        );
        assert!(
            duplicates(&texts(&[
                (ISLAND, "right_cmd+right_cmd"),
                ("dictation", "right_opt+right_opt"),
                ("clipboard", "right_shift+right_shift"),
                (OPEN, "ctrl+ctrl"),
            ]))
            .is_empty(),
            "another modifier's right side"
        );
    }

    #[test]
    fn a_combination_an_earlier_hotkey_has_is_a_duplicate_however_it_is_written() {
        assert_eq!(
            duplicates(&texts(&[
                (ISLAND, "cmd+shift+t"),
                ("clipboard", "ctrl+opt+cmd+v"),
                (OPEN, "shift+super+t"),
            ])),
            [OPEN],
            "the same combination written otherwise; open, last, loses"
        );
        let default = hotkey_set(
            "ctrl+opt+cmd+v".into(),
            "ctrl+opt+cmd+i".into(),
            vec![("clipboard", "ctrl+opt+cmd+v".into())],
            |_| true,
        );
        assert_eq!(duplicates(&default), [OPEN], "a feature keeps its own");
        assert_eq!(
            duplicates(&texts(&[
                (ISLAND, "F5"),
                ("clipboard", "f5"),
                ("audio", "cmd+f5"),
                (OPEN, " f5 "),
            ])),
            ["clipboard", OPEN],
            "three of one: the first keeps it"
        );
        assert_eq!(
            duplicates(&texts(&[
                (ISLAND, ""),
                ("clipboard", ""),
                ("audio", "  "),
                (OPEN, ""),
            ])),
            [] as [&str; 0],
            "no key clashes with none"
        );
        assert_eq!(
            duplicates(&texts(&[(ISLAND, "shift+v"), (OPEN, "shift+v")])),
            [] as [&str; 0],
            "a bad text asks for no key"
        );
        assert_eq!(
            duplicates(&texts(&[
                (ISLAND, "cmd+shift+t"),
                ("clipboard", "ctrl+shift+t"),
                (OPEN, "cmd+t"),
            ])),
            [] as [&str; 0],
            "different modifiers differ"
        );
    }

    fn requested(texts: &[(&'static str, String)]) -> Vec<HotkeyRequest> {
        requests(texts, &duplicates(texts))
    }

    #[test]
    fn a_changed_hotkey_setting_changes_only_its_own_request() {
        let before = texts(&[
            (ISLAND, "ctrl+opt+cmd+i"),
            ("clipboard", "ctrl+opt+cmd+v"),
            ("dictation", "ctrl+opt+cmd+d"),
            (OPEN, ""),
        ]);
        let mut after = before.clone();
        after[2].1 = "ctrl+opt+d".into();
        let (old, new) = (requested(&before), requested(&after));
        assert_eq!(old.len(), 4);
        for (old, new) in old.iter().zip(&new) {
            assert_eq!(old.id, new.id, "the same order");
            if new.id == "dictation" {
                assert_eq!(new.preferred, Hotkey::parse("ctrl+opt+d").unwrap());
            } else {
                assert_eq!(old, new, "{}", new.id);
            }
        }
        after[3].1 = "f6".into();
        let opened = requested(&after);
        assert_eq!(
            opened[3].preferred,
            Hotkey::parse("f6").unwrap(),
            "the last one"
        );
        assert_eq!(opened[..3], new[..3]);
    }

    #[test]
    fn a_cleared_hotkey_asks_for_no_key_or_leaves_the_set() {
        let cleared = hotkey_set(
            String::new(),
            "ctrl+opt+cmd+i".into(),
            vec![("clipboard", String::new())],
            |_| true,
        );
        let requests = requested(&cleared);
        let ids: Vec<_> = requests.iter().map(|request| request.id).collect();
        assert_eq!(
            ids,
            [ISLAND, "clipboard", OPEN],
            "a feature without a hotkey (dictation's empty text) is not in the set"
        );
        assert!(requests[0].preferred.is_some());
        assert_eq!(requests[1].preferred, None, "an empty text: no key");
        assert_eq!(requests[2].preferred, None);
        assert!(
            requested(&texts(&[(ISLAND, "  "), (OPEN, "")]))
                .iter()
                .all(|request| request.preferred.is_none()),
            "everything cleared registers nothing"
        );
    }

    #[test]
    fn a_recorded_duplicate_keeps_the_start_rule_the_earlier_hotkey_keeps_it() {
        let clash = texts(&[
            (ISLAND, ""),
            ("clipboard", "ctrl+opt+cmd+v"),
            ("dictation", "cmd+ctrl+opt+V"),
            (OPEN, "ctrl+opt+cmd+v"),
        ]);
        assert_eq!(duplicates(&clash), ["dictation", OPEN]);
        let requests = requested(&clash);
        assert_eq!(
            requests[1].preferred,
            Hotkey::parse("ctrl+opt+cmd+v").unwrap(),
            "the first keeps it"
        );
        assert_eq!(requests[2].preferred, None, "a later one asks for none");
        assert_eq!(requests[3].preferred, None);
        let mut moved = clash.clone();
        moved[1].1 = "ctrl+opt+cmd+c".into();
        assert_eq!(
            duplicates(&moved),
            [OPEN],
            "the first free one wins it next"
        );
        assert_eq!(
            requested(&moved)[2].preferred,
            Hotkey::parse("ctrl+opt+cmd+v").unwrap()
        );
    }

    #[test]
    fn each_hotkey_owner_names_a_text_setting_that_applies_at_once() {
        let registry = crate::settings_commands::tests::registry();
        let owners: Vec<_> = toolcrab_ui::hotkeys::SETTINGS
            .iter()
            .map(|(owner, _)| *owner)
            .collect();
        assert_eq!(owners, [OPEN, ISLAND, "clipboard", "dictation", "launcher"]);
        for (owner, name) in toolcrab_ui::hotkeys::SETTINGS {
            let spec = toolcrab_core::setting::find(&registry, name)
                .unwrap_or_else(|error| panic!("{owner}: {error}"));
            assert_eq!(spec.key, KEY, "{name}");
            assert!(matches!(spec.kind, Kind::Text { check: Some(_) }), "{name}");
            let restart = toolcrab_ui::i18n::words()
                .desktop_assigns_hotkeys
                .then_some("after Toolcrab restarts");
            assert_eq!(spec.restart, restart, "{name}");
        }
        for id in ["clipboard", "dictation", "launcher"] {
            assert!(
                crate::features::uis().get(id).is_some(),
                "{id} is a feature"
            );
        }
    }

    #[test]
    fn a_request_names_what_it_does_and_asks_only_for_a_valid_key() {
        let valid = request("clipboard", " cmd+shift+v ");
        assert_eq!(valid.id, "clipboard");
        assert_eq!(valid.description, "Clipboard history");
        assert_eq!(valid.preferred, Hotkey::parse("cmd+shift+v").unwrap());
        assert!(valid.preferred.is_some());
        assert_eq!(request(ISLAND, "").description, "Island");
        assert_eq!(request(ISLAND, "").preferred, None);
        assert_eq!(request(ISLAND, "shift+v").preferred, None, "too weak");
        assert_eq!(request(ISLAND, "cmd+").preferred, None, "malformed");
        assert_eq!(
            request(ISLAND, "f5").preferred,
            Hotkey::parse("f5").unwrap()
        );
        let open = request(OPEN, "super+shift+t");
        assert_eq!(open.description, "Open Toolcrab");
        assert_eq!(
            open.preferred,
            Hotkey::parse("cmd+shift+t").unwrap(),
            "super is cmd"
        );
    }

    #[test]
    fn the_open_hotkey_is_read_from_general_with_the_os_default() {
        let default = toolcrab_ui::i18n::words().open_hotkey;
        assert_eq!(open_hotkey(&Settings::default()), default, "absent");
        let mut set = Settings::default();
        set.set_key(SECTION, KEY, "ctrl+opt+cmd+t");
        assert_eq!(open_hotkey(&set), "ctrl+opt+cmd+t");
        set.set_key(SECTION, KEY, "");
        assert_eq!(open_hotkey(&set), "", "empty: no hotkey, not the default");
        set.set_key(SECTION, KEY, 5_i64);
        assert_eq!(open_hotkey(&set), default, "not text");
        set.set_key(SECTION, "hide_from_capture", "always");
        set.set_key(SECTION, KEY, "f6");
        assert_eq!(open_hotkey(&set), "f6", "next to other general keys");
        assert_eq!(setting().default, json!(default));
    }

    fn failed(message: &str) -> HotkeyBinding {
        HotkeyBinding::Failed {
            message: message.into(),
            taken: true,
        }
    }

    #[test]
    fn the_hotkeys_line_counts_each_outcome_without_key_texts() {
        let active = HotkeyBinding::Active { shown: None };
        let ready = |bindings| HotkeysStatus {
            state: HotkeysState::Ready,
            bindings,
        };
        let text = |id, key: &str| (id, key.to_string());

        let all = [text(OPEN, "cmd+t"), text(ISLAND, "cmd+i")];
        let status = ready(vec![(OPEN, active.clone()), (ISLAND, active.clone())]);
        assert_eq!(hotkeys_summary(&all, &[], &status), "hotkeys: 2 active");

        let some_unset = [
            text(OPEN, "cmd+t"),
            text(ISLAND, ""),
            text("timer", "  "),
            text("color", "cmd+k"),
        ];
        let status = ready(vec![
            (OPEN, active.clone()),
            (ISLAND, HotkeyBinding::Unassigned),
            ("timer", HotkeyBinding::Unassigned),
            ("color", active.clone()),
        ]);
        assert_eq!(
            hotkeys_summary(&some_unset, &[], &status),
            "hotkeys: 2 active, 2 not set"
        );

        let mixed = [
            text(OPEN, "cmd+t"),
            text(ISLAND, "cmd+i"),
            text("timer", "cmd+shift+t"),
            text("color", "cmd+t"),
            text("audio", "nonsense+"),
            text("monitor", "cmd+m"),
        ];
        let status = ready(vec![
            (OPEN, active.clone()),
            (ISLAND, active.clone()),
            ("timer", failed("held")),
            ("color", HotkeyBinding::Unassigned),
            ("audio", HotkeyBinding::Unassigned),
            ("monitor", HotkeyBinding::Unassigned),
        ]);
        let line = hotkeys_summary(&mixed, &["color"], &status);
        assert_eq!(
            line,
            "hotkeys: 2 active, 1 invalid, 1 unbound, 1 failed, 1 duplicate"
        );
        assert!(!line.contains("cmd"), "no key texts: {line}");

        let pending = HotkeysStatus {
            state: HotkeysState::Pending,
            bindings: Vec::new(),
        };
        assert_eq!(
            hotkeys_summary(&all, &[], &pending),
            "hotkeys: 0 active, 2 unbound",
            "a key asked for and not yet given is not 'not set'"
        );
        assert_eq!(
            hotkeys_summary(&[], &[], &pending),
            "hotkeys: 0 active",
            "none at all"
        );
    }

    #[test]
    fn a_problem_is_logged_once_however_often_it_is_reported() {
        let texts = [(OPEN, "cmd+t".to_string()), (ISLAND, "cmd+i".to_string())];
        let status = |state, open| HotkeysStatus {
            state,
            bindings: vec![(OPEN, open), (ISLAND, HotkeyBinding::Unassigned)],
        };
        let broken = status(
            HotkeysState::Failed("no bus".into()),
            HotkeyBinding::Unassigned,
        );
        assert_eq!(new_problems(None, &broken, &texts), ["no hotkeys: no bus"]);
        assert!(
            new_problems(Some(&broken), &broken, &texts).is_empty(),
            "read and then queued as a change"
        );
        let other = status(
            HotkeysState::Failed("gone".into()),
            HotkeyBinding::Unassigned,
        );
        assert_eq!(
            new_problems(Some(&broken), &other, &texts),
            ["no hotkeys: gone"]
        );
        let pending = status(HotkeysState::Pending, HotkeyBinding::Unassigned);
        assert!(new_problems(None, &pending, &texts).is_empty());
        let cancelled = status(HotkeysState::Cancelled, HotkeyBinding::Unassigned);
        assert_eq!(new_problems(Some(&pending), &cancelled, &texts).len(), 1);

        let taken = status(HotkeysState::Ready, failed("held"));
        assert_eq!(new_problems(None, &taken, &texts), ["no open hotkey: held"]);
        assert!(new_problems(Some(&taken), &taken, &texts).is_empty());
        let retaken = status(HotkeysState::Ready, failed("held again"));
        assert_eq!(
            new_problems(Some(&taken), &retaken, &texts),
            ["no open hotkey: held again"]
        );
        let ready = status(HotkeysState::Ready, HotkeyBinding::Active { shown: None });
        assert!(new_problems(Some(&taken), &ready, &texts).is_empty());
    }

    #[test]
    fn the_tray_shows_the_marks_in_a_fixed_order() {
        use TrayMark::{Awake, Recording, Timer};
        assert!(shown_marks([], true).is_empty(), "no features");
        assert_eq!(
            shown_marks([Awake, Timer(5), Recording], true),
            [Recording, Timer(5), Awake],
            "whatever the registration order"
        );
        assert_eq!(shown_marks([Awake], true), [Awake]);
        assert_eq!(
            shown_marks([Awake, Timer(5), Recording], false),
            [Recording],
            "a recording shows whatever the setting says"
        );
        assert!(shown_marks([Awake, Timer(0)], false).is_empty());
    }

    #[test]
    fn the_tray_shows_the_attention_and_the_recording_keeps_the_first_place() {
        use crate::attention::Tone::{Error, Info, Warning};
        use TrayMark::{Awake, Recording, Timer};
        let with = |tone, features: &[TrayMark], activities| {
            shown_marks(
                features.iter().copied().chain(attention_mark(true, tone)),
                activities,
            )
        };
        assert_eq!(attention_mark(true, None), None, "no items");
        assert_eq!(attention_mark(true, Some(Info)), Some(TrayMark::Info));
        assert_eq!(attention_mark(true, Some(Warning)), Some(TrayMark::Warning));
        assert_eq!(attention_mark(true, Some(Error)), Some(TrayMark::Error));
        for tone in [None, Some(Info), Some(Warning), Some(Error)] {
            assert_eq!(attention_mark(false, tone), None, "off: {tone:?}");
        }
        assert_eq!(with(Some(Info), &[], true), [TrayMark::Info]);
        assert_eq!(
            with(Some(Info), &[Timer(3), Awake], true),
            [Timer(3), Awake, TrayMark::Info],
            "information never hides an activity where one mark fits"
        );
        assert_eq!(
            with(Some(Info), &[Timer(3)], false),
            [TrayMark::Info],
            "information shows whatever the activities setting says"
        );
        assert_eq!(
            with(Some(Info), &[Recording], true),
            [Recording, TrayMark::Info]
        );
        assert_eq!(with(Some(Warning), &[], true), [TrayMark::Warning]);
        assert_eq!(with(Some(Error), &[], true), [TrayMark::Error]);
        assert_eq!(
            with(Some(Error), &[Awake, Recording], true),
            [Recording, TrayMark::Error, Awake],
            "the recording first: where one mark fits, its red dot"
        );
        assert_eq!(
            with(Some(Warning), &[Timer(3)], true),
            [TrayMark::Warning, Timer(3)],
            "the attention before the activities"
        );
        assert_eq!(
            with(Some(Warning), &[Timer(3), Awake], false),
            [TrayMark::Warning],
            "the attention shows whatever the activities setting says"
        );
    }

    #[test]
    fn the_activities_go_to_the_tray_unless_the_island_shows_them() {
        use toolcrab_island::IslandSettings;
        let settings = |show_activities: bool, activities_in: &str| IslandSettings {
            show_activities,
            activities_in: activities_in.into(),
            ..Default::default()
        };
        assert!(IslandSettings::default().show_activities);
        assert!(
            activities_on_tray(&IslandSettings::default(), true),
            "tray by default"
        );
        assert!(activities_on_tray(&settings(true, "tray"), false));
        assert!(!activities_on_tray(&settings(true, "island"), true));
        assert!(
            activities_on_tray(&settings(true, "island"), false),
            "no island, no ears: the tray"
        );
        assert!(
            !activities_on_tray(&settings(false, "tray"), true),
            "off is off"
        );
        assert!(!activities_on_tray(&settings(false, "island"), false));
        assert!(
            activities_on_tray(&settings(true, "nonsense"), true),
            "unknown means the tray"
        );
    }

    #[test]
    fn every_state_that_stops_the_hotkeys_is_said() {
        assert_eq!(state_problem(&HotkeysState::Pending), None);
        assert_eq!(state_problem(&HotkeysState::Ready), None);
        for state in [
            HotkeysState::Cancelled,
            HotkeysState::Unsupported,
            HotkeysState::Failed("no bus".into()),
        ] {
            assert!(state_problem(&state).is_some_and(|text| !text.is_empty()));
        }
        assert!(
            state_problem(&HotkeysState::DesktopFileMissing)
                .is_some_and(|text| text.contains(&format!("{}.desktop", crate::APP_ID)))
        );
        assert_eq!(
            state_problem(&HotkeysState::Failed("no bus".into())).as_deref(),
            Some("no bus")
        );
    }

    /// A feature that this session offers or not and whose start works or fails.
    struct Fake {
        id: &'static str,
        offered: bool,
        fails: bool,
    }

    impl toolcrab_core::Feature for Fake {
        fn id(&self) -> &'static str {
            self.id
        }

        fn offers(&self, _: Option<Capability>) -> bool {
            self.offered
        }

        fn start(&mut self) -> anyhow::Result<()> {
            if self.fails {
                anyhow::bail!("no device");
            }
            Ok(())
        }

        fn stop(&mut self) {}
    }

    const OWNERS: [&str; 3] = [ISLAND, "clipboard", "dictation"];

    /// The hotkey owners as fakes, `offered` and `fails` by id.
    fn registry(offered: impl Fn(&str) -> bool, fails: impl Fn(&str) -> bool) -> Registry {
        let mut registry = Registry::default();
        for id in OWNERS {
            registry.register(Box::new(Fake {
                id,
                offered: offered(id),
                fails: fails(id),
            }));
        }
        registry
    }

    /// `hotkey_set` of what `registry` runs, `clipboard` and `dictation` with these texts.
    fn bound_by(
        registry: &Registry,
        clipboard: &str,
        dictation: &str,
    ) -> Vec<(&'static str, String)> {
        hotkey_set(
            "f5".into(),
            "ctrl+opt+cmd+i".into(),
            vec![
                ("clipboard", clipboard.into()),
                ("dictation", dictation.into()),
            ],
            |id| registry.is_running(id),
        )
    }

    fn ids(set: &[(&'static str, String)]) -> Vec<&'static str> {
        set.iter().map(|(id, _)| *id).collect()
    }

    #[test]
    fn only_a_running_feature_has_its_hotkey() {
        for owner in OWNERS {
            let others: Vec<&str> = OWNERS.iter().copied().filter(|id| *id != owner).collect();
            let with_others_then_open = |owner_in: bool| -> Vec<&str> {
                OWNERS
                    .iter()
                    .copied()
                    .filter(|id| *id != owner || owner_in)
                    .chain([OPEN])
                    .collect()
            };
            let mut running = registry(|_| true, |_| false);
            assert!(running.sync(&|_| true).is_empty());
            let set = bound_by(&running, "ctrl+opt+cmd+v", "ctrl+opt+cmd+d");
            assert_eq!(ids(&set), with_others_then_open(true), "{owner} running");

            let mut stopped = registry(|_| true, |_| false);
            stopped.sync(&|id| id != owner);
            let set = bound_by(&stopped, "ctrl+opt+cmd+v", "ctrl+opt+cmd+d");
            assert_eq!(ids(&set), with_others_then_open(false), "{owner} off");

            let mut missing = registry(|id| id != owner, |_| false);
            assert!(
                missing.sync(&|_| true).is_empty(),
                "not offered is no failure"
            );
            let set = bound_by(&missing, "ctrl+opt+cmd+v", "ctrl+opt+cmd+d");
            assert_eq!(
                ids(&set),
                with_others_then_open(false),
                "{owner} not offered"
            );

            let mut failed = registry(|_| true, |id| id == owner);
            let errors = failed.sync(&|_| true);
            assert_eq!(errors.len(), 1, "{owner}");
            let set = bound_by(&failed, "ctrl+opt+cmd+v", "ctrl+opt+cmd+d");
            assert_eq!(ids(&set), with_others_then_open(false), "{owner} failed");
            assert!(others.iter().all(|id| failed.is_running(id)));
        }
    }

    #[test]
    fn turning_a_module_off_then_on_rebinds_without_then_with_its_hotkey() {
        let mut registry = registry(|_| true, |_| false);
        registry.sync(&|_| true);
        let before = registry.features();
        registry.sync(&|id| id != "clipboard");
        let off = registry.features();
        assert_eq!(
            crate::features::running_changes(&before, &off),
            [("clipboard", false)]
        );
        let set = bound_by(&registry, "ctrl+opt+cmd+v", "ctrl+opt+cmd+d");
        assert_eq!(ids(&set), [ISLAND, "dictation", OPEN]);

        registry.sync(&|id| id != "clipboard");
        assert!(
            crate::features::running_changes(&off, &registry.features()).is_empty(),
            "nothing changed: no rebind"
        );

        registry.sync(&|_| true);
        assert_eq!(
            crate::features::running_changes(&off, &registry.features()),
            [("clipboard", true)]
        );
        let set = bound_by(&registry, "ctrl+opt+cmd+v", "ctrl+opt+cmd+d");
        assert_eq!(ids(&set), [ISLAND, "clipboard", "dictation", OPEN]);
    }

    #[test]
    fn a_feature_that_fails_to_start_changes_nothing_and_has_no_hotkey() {
        let mut registry = registry(|_| true, |id| id == "dictation");
        registry.sync(&|id| id != "dictation");
        let before = registry.features();
        let errors = registry.sync(&|_| true);
        assert_eq!(
            errors.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            ["dictation"]
        );
        assert!(crate::features::running_changes(&before, &registry.features()).is_empty());
        let set = bound_by(&registry, "ctrl+opt+cmd+v", "ctrl+opt+cmd+d");
        assert_eq!(ids(&set), [ISLAND, "clipboard", OPEN]);
    }

    #[test]
    fn a_stopped_feature_leaves_a_shared_combination_to_the_running_one() {
        let shared = "ctrl+opt+cmd+v";
        let mut registry = registry(|_| true, |_| false);
        registry.sync(&|_| true);
        let both = bound_by(&registry, shared, shared);
        assert_eq!(duplicates(&both), ["dictation"], "the earlier one keeps it");

        registry.sync(&|id| id != "clipboard");
        let dictation_only = bound_by(&registry, shared, shared);
        assert_eq!(ids(&dictation_only), [ISLAND, "dictation", OPEN]);
        assert!(duplicates(&dictation_only).is_empty());
        assert_eq!(
            requested(&dictation_only)[1].preferred,
            Hotkey::parse(shared).unwrap(),
            "dictation gets the combination"
        );

        registry.sync(&|id| id != "dictation");
        let clipboard_only = bound_by(&registry, shared, shared);
        assert_eq!(ids(&clipboard_only), [ISLAND, "clipboard", OPEN]);
        assert!(duplicates(&clipboard_only).is_empty());
    }

    /// `hotkey_set` as `bind_hotkeys` builds it: `keeps_hotkey` of `desktop_assigns`, what
    /// `offered` gives and what `registry` runs.
    fn bound_where(
        desktop_assigns: bool,
        offered: impl Fn(&str) -> bool,
        registry: &Registry,
    ) -> Vec<&'static str> {
        ids(&hotkey_set(
            "f5".into(),
            "ctrl+opt+cmd+i".into(),
            vec![
                ("clipboard", "ctrl+opt+cmd+v".into()),
                ("dictation", "ctrl+opt+cmd+d".into()),
            ],
            |id| keeps_hotkey(desktop_assigns, offered(id), registry.is_running(id)),
        ))
    }

    #[test]
    fn a_desktop_that_assigns_the_keys_keeps_a_stopped_modules_hotkey() {
        let mut registry = registry(|_| true, |_| false);
        registry.sync(&|id| id != "clipboard");
        assert_eq!(
            bound_where(true, |_| true, &registry),
            [ISLAND, "clipboard", "dictation", OPEN]
        );
        assert_eq!(
            bound_where(false, |_| true, &registry),
            [ISLAND, "dictation", OPEN]
        );
        registry.sync(&|_| false);
        assert_eq!(
            bound_where(true, |_| true, &registry),
            [ISLAND, "clipboard", "dictation", OPEN],
            "nothing runs at start"
        );
        assert_eq!(bound_where(false, |_| true, &registry), [OPEN]);
    }

    #[test]
    fn a_desktop_that_assigns_the_keys_leaves_out_what_this_session_cannot_run() {
        let mut registry = registry(|id| id != "dictation", |_| false);
        registry.sync(&|_| true);
        let offered = |id: &str| id != "dictation";
        assert_eq!(
            bound_where(true, offered, &registry),
            [ISLAND, "clipboard", OPEN]
        );
        assert_eq!(
            bound_where(false, offered, &registry),
            [ISLAND, "clipboard", OPEN]
        );
    }

    #[test]
    fn keeps_hotkey_follows_capability_under_the_desktop_and_running_elsewhere() {
        for (desktop_assigns, offered, running, kept) in [
            (true, true, true, true),
            (true, true, false, true),
            (true, false, false, false),
            (false, true, true, true),
            (false, true, false, false),
            (false, false, false, false),
        ] {
            assert_eq!(
                keeps_hotkey(desktop_assigns, offered, running),
                kept,
                "desktop {desktop_assigns}, offered {offered}, running {running}"
            );
        }
    }

    #[test]
    fn a_stopped_module_never_takes_a_combination_from_a_running_one_or_open() {
        let shared = "ctrl+opt+cmd+v";
        let mut registry = registry(|_| true, |_| false);
        registry.sync(&|id| id != "clipboard");
        let set = hotkey_set(
            shared.into(),
            "ctrl+opt+cmd+i".into(),
            vec![("clipboard", shared.into()), ("dictation", shared.into())],
            |id| keeps_hotkey(true, true, registry.is_running(id)),
        );
        let acts = |id: &str| press_acts(id, |id| registry.is_running(id));
        let marked = super::duplicates(&set, acts);
        assert_eq!(
            marked,
            ["clipboard", OPEN],
            "running dictation keeps it over stopped clipboard and over open"
        );
        let requests = requests(&set, &marked);
        assert_eq!(requests[2].id, "dictation");
        assert_eq!(requests[2].preferred, Hotkey::parse(shared).unwrap());
        assert_eq!(
            requests[1].preferred, None,
            "stopped clipboard asks for none"
        );

        let stopped = |id: &str| id != "clipboard";
        assert_eq!(
            super::duplicates(&texts(&[("clipboard", "f5"), (OPEN, " F5 ")]), stopped),
            ["clipboard"],
            "open, last, still wins over a stopped module"
        );
        let running_pair = texts(&[
            (ISLAND, "ctrl+opt+cmd+i"),
            ("clipboard", shared),
            ("dictation", shared),
            (OPEN, "f5"),
        ]);
        assert_eq!(
            super::duplicates(&running_pair, |_| true),
            ["dictation"],
            "two running: the earlier keeps it"
        );
        assert_eq!(
            super::duplicates(&running_pair, |id| !matches!(id, "clipboard" | "dictation")),
            ["dictation"],
            "two stopped: the earlier keeps it"
        );
        assert_eq!(
            super::duplicates(
                &texts(&[(ISLAND, "f5"), ("clipboard", "f6"), (OPEN, "f7")]),
                stopped
            ),
            [] as [&str; 0],
            "no clash: a stopped one is not marked"
        );
        assert_eq!(
            super::duplicates(
                &texts(&[
                    (ISLAND, ""),
                    ("clipboard", ""),
                    ("dictation", " "),
                    (OPEN, "")
                ]),
                stopped
            ),
            [] as [&str; 0],
            "no key clashes with none"
        );
    }

    #[test]
    fn a_press_of_a_stopped_modules_hotkey_does_nothing() {
        let mut registry = registry(|_| true, |_| false);
        registry.sync(&|id| id != "clipboard");
        let runs = |id: &str| registry.is_running(id);
        assert!(!press_acts("clipboard", runs));
        assert!(press_acts("dictation", runs));
        assert!(press_acts(ISLAND, runs));
        assert!(press_acts(OPEN, runs));
        registry.sync(&|_| false);
        let runs = |id: &str| registry.is_running(id);
        assert!(!press_acts(ISLAND, runs));
        assert!(press_acts(OPEN, runs), "open needs no feature");
    }

    #[test]
    fn turning_a_module_on_under_the_desktop_makes_its_press_act_without_a_rebind() {
        let mut registry = registry(|_| true, |_| false);
        registry.sync(&|id| id != "clipboard");
        let bound_at_start = bound_where(true, |_| true, &registry);
        assert!(!press_acts("clipboard", |id| registry.is_running(id)));

        registry.sync(&|_| true);
        assert!(bound_at_start.contains(&"clipboard"));
        assert!(press_acts("clipboard", |id| registry.is_running(id)));

        registry.sync(&|id| id != "clipboard");
        assert!(!press_acts("clipboard", |id| registry.is_running(id)));
    }
}
