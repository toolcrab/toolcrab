//! The global hotkeys as the Settings rows and the tray show them: why one from the settings
//! did not register (the log alone is not seen), and the app's registered set with its latest
//! status, which says the keys where the desktop assigns them. Keyed by the owner: `"open"`,
//! `"island"` or a feature id. Where Toolcrab registers the keys itself, a row records a new
//! combination from a key press and stores it in the owner's setting (`SETTINGS`).

use std::collections::BTreeMap;

use gpui::prelude::*;
use gpui::{AnyElement, App, Div, Global, Keystroke, SharedString, Subscription, Window, div};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::kbd::Kbd;
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::{ActiveTheme, Selectable, Sizable, h_flex, v_flex};
use serde_json::Value;
use toolcrab_core::setting::SettingSpec;
use toolcrab_platform::{
    Hotkey, HotkeyBinding, HotkeyEvent, HotkeyRequest, Hotkeys, HotkeysState, HotkeysStatus, Key,
    KeySide, ModifierKey, Modifiers, OsWords,
};

use crate::host;
use crate::settings_page::{Control, Text};
use crate::t;

/// Per owner, the registry setting (`section.key`) its row stores the combination in.
pub const SETTINGS: [(&str, &str); 5] = [
    ("open", "general.hotkey"),
    ("island", "island.hotkey"),
    ("clipboard", "clipboard.hotkey"),
    ("dictation", "dictation.hotkey"),
    ("launcher", "launcher.hotkey"),
];

/// The setting of `owner`'s hotkey; `None` for an owner `SETTINGS` does not name.
pub fn setting(owner: &str) -> Option<&'static str> {
    SETTINGS
        .iter()
        .find(|(known, _)| *known == owner)
        .map(|(_, setting)| *setting)
}

/// What went wrong with a hotkey.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyProblem {
    /// Another app (or the system) holds the combination.
    Taken,
    /// An earlier hotkey of Toolcrab's has the same combination.
    Duplicate,
}

impl HotkeyProblem {
    /// The key of the text that says it.
    pub fn text_key(self) -> &'static str {
        match self {
            HotkeyProblem::Taken => crate::key!("settings.hotkey_taken"),
            HotkeyProblem::Duplicate => crate::key!("settings.hotkey_duplicate"),
        }
    }
}

/// Per owner, the hotkey text that was tried and what went wrong with it.
#[derive(Default)]
struct Problems(BTreeMap<&'static str, (String, HotkeyProblem)>);

impl Global for Problems {}

impl Problems {
    fn set(&mut self, owner: &'static str, text: &str, problem: Option<HotkeyProblem>) {
        match problem {
            Some(problem) => self.0.insert(owner, (text.trim().to_string(), problem)),
            None => self.0.remove(owner),
        };
    }

    fn get(&self, owner: &str, text: &str) -> Option<HotkeyProblem> {
        let (tried, problem) = self.0.get(owner)?;
        (tried == text.trim()).then_some(*problem)
    }
}

/// Records the outcome of registering `owner`'s hotkey `text` (`None`: it registered or there
/// is none).
pub fn set_problem(cx: &mut App, owner: &'static str, text: &str, problem: Option<HotkeyProblem>) {
    cx.default_global::<Problems>().set(owner, text, problem);
}

/// What went wrong registering `owner`'s hotkey, when it was `text` (surrounding spaces aside):
/// a text changed since (applied after a restart) was never tried.
pub fn problem(cx: &App, owner: &str, text: &str) -> Option<HotkeyProblem> {
    cx.try_global::<Problems>()?.get(owner, text)
}

/// The app's hotkeys as registered, with the status they last reported.
struct Registered {
    hotkeys: Box<dyn Hotkeys>,
    status: HotkeysStatus,
}

impl Global for Registered {}

/// Keeps the app's registered `hotkeys` (for the rest of the run) with `status`, their status
/// now.
pub fn set_registered(cx: &mut App, hotkeys: Box<dyn Hotkeys>, status: HotkeysStatus) {
    cx.set_global(Registered { hotkeys, status });
}

/// Records the status the hotkeys reported last (`HotkeyEvent::Changed`).
pub fn set_status(cx: &mut App, status: HotkeysStatus) {
    if cx.has_global::<Registered>() {
        cx.global_mut::<Registered>().status = status;
    }
}

/// The hotkeys' latest status; `None` when none are registered.
pub fn status(cx: &App) -> Option<&HotkeysStatus> {
    cx.try_global::<Registered>()
        .map(|registered| &registered.status)
}

/// Unregisters the app's hotkeys (their handle is dropped) until `set_registered`.
pub fn unregister(cx: &mut App) {
    if cx.has_global::<Registered>() {
        drop(cx.remove_global::<Registered>());
    }
}

/// Registers the app's hotkeys again as the settings give them now (the app does it): the
/// `FeatureUi::live` of a hotkey setting.
pub fn rebind(cx: &mut App) {
    host::rebind_hotkeys(cx);
}

/// The owners' hotkey texts as the app registered them last.
#[derive(Default)]
struct Bound(Vec<(&'static str, String)>);

impl Global for Bound {}

/// Keeps `texts`, the hotkey text of each owner just registered.
pub fn set_bound(cx: &mut App, texts: Vec<(&'static str, String)>) {
    cx.set_global(Bound(texts));
}

/// The hotkey text of each owner as registered last; empty before the first registration.
pub fn bound(cx: &App) -> &[(&'static str, String)] {
    cx.try_global::<Bound>().map_or(&[], |bound| &bound.0)
}

/// `owner`'s hotkey while it works, as the app shows keys: the key the desktop assigned, else the
/// text registered last (`shown_text`).
pub fn working_key(cx: &App, owner: &str) -> Option<String> {
    let (_, text) = bound(cx).iter().find(|(bound, _)| *bound == owner)?;
    working_in(status(cx), owner, text)
}

fn working_in(status: Option<&HotkeysStatus>, owner: &str, text: &str) -> Option<String> {
    let status = status.filter(|status| status.state == HotkeysState::Ready)?;
    match status.binding(owner) {
        HotkeyBinding::Active { shown: Some(shown) } => Some(shown.clone()),
        HotkeyBinding::Active { shown: None } => shown_text(text),
        HotkeyBinding::Unassigned | HotkeyBinding::Failed { .. } => None,
    }
}

/// Asks the desktop for the keys again (its dialog shows once more).
pub fn ask_again(cx: &App) {
    if let Some(registered) = cx.try_global::<Registered>() {
        registered.hotkeys.ask_again();
    }
}

/// Whether the desktop's place for changing the keys can be opened (`configure`).
pub fn can_configure(cx: &App) -> bool {
    cx.try_global::<Registered>()
        .is_some_and(|registered| registered.hotkeys.can_configure())
}

/// Opens the desktop's dialog or settings page for the keys.
pub fn configure(cx: &App) {
    if let Some(registered) = cx.try_global::<Registered>() {
        registered.hotkeys.configure();
    }
}

/// Whether the desktop would assign the keys once Toolcrab is in its apps menu (`install`).
pub fn can_install(cx: &App) -> bool {
    cx.try_global::<Registered>()
        .is_some_and(|registered| registered.hotkeys.can_install())
}

/// Adds Toolcrab to the desktop's apps menu, then asks the desktop for the keys again.
pub fn install(cx: &App) {
    if let Some(registered) = cx.try_global::<Registered>() {
        registered.hotkeys.install();
    }
}

/// What a hotkey row shows where the desktop assigns the keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Assigned {
    /// The key as the desktop words it; `None`: no key.
    pub key: Option<String>,
    /// The key of the sentence that says why no key works, shown as the row's description.
    pub problem: Option<&'static str>,
    /// The user dismissed the desktop's dialog: offer to ask again.
    pub ask: bool,
}

/// What `owner`'s row shows from the hotkeys' `status` (`None`: none registered).
pub fn assigned(status: Option<&HotkeysStatus>, owner: &str) -> Assigned {
    let shown = |problem, ask| Assigned {
        key: None,
        problem,
        ask,
    };
    let Some(status) = status else {
        return shown(None, false);
    };
    match &status.state {
        HotkeysState::Pending | HotkeysState::Ready => Assigned {
            key: match status.binding(owner) {
                HotkeyBinding::Active { shown } => shown.clone(),
                HotkeyBinding::Unassigned | HotkeyBinding::Failed { .. } => None,
            },
            problem: None,
            ask: false,
        },
        HotkeysState::Cancelled => shown(Some(crate::key!("settings.hotkeys.dismissed")), true),
        HotkeysState::DesktopFileMissing => shown(
            Some(crate::key!("settings.hotkeys.desktop_file_missing")),
            false,
        ),
        HotkeysState::Unsupported => {
            shown(Some(crate::key!("settings.hotkeys.unsupported")), false)
        }
        HotkeysState::Failed(_) => shown(Some(crate::key!("settings.hotkeys.failed")), true),
    }
}

/// The value of `owner`'s hotkey row. Where the desktop assigns the keys it is the key the
/// desktop gave with the buttons that lead on, and the row's description follows the hotkeys'
/// status (`desktop_description`). Elsewhere it records a combination into the owner's
/// setting: `current`, the setting's text, shows as key caps (else `configured`, the page's
/// text for it: none, invalid), with why it did not register. A `current` that needs Fn held
/// says so under the row's description (`fn_note`).
pub fn field(owner: &'static str, configured: String, current: String) -> Control {
    let note = fn_note(&current, &crate::i18n::words());
    let desktop_assigns = crate::i18n::words().desktop_assigns_hotkeys;
    let control = Control::custom("hotkey", move |_, window, cx| {
        if desktop_assigns {
            return assigned_field(owner, cx);
        }
        match setting(owner) {
            Some(setting) => recorder(owner, setting, &configured, &current, window, cx),
            None => configured_text(&configured, problem(cx, owner, &current)).into_any_element(),
        }
    })
    .note(note);
    if !desktop_assigns {
        return control;
    }
    control.live_description(move |cx| {
        let keys = desktop_description(
            &assigned(status(cx), owner),
            can_install(cx),
            can_configure(cx),
        );
        keys.iter().map(|key| t!(key)).collect::<Vec<_>>().join(" ")
    })
}

/// The keys of the sentences that describe a row where the desktop assigns the keys, from what
/// the row `shows` and whether it offers “Set up…” (`installs`) and “Change…” (`configures`).
fn desktop_description(shows: &Assigned, installs: bool, configures: bool) -> Vec<&'static str> {
    match shows.problem {
        Some(problem) if installs => {
            vec![problem, crate::key!("settings.hotkeys.set_up_description")]
        }
        Some(problem) => vec![problem],
        None if configures => vec![crate::key!("settings.hotkeys.desktop_assigns")],
        None => vec![crate::key!("settings.hotkeys.desktop_description")],
    }
}

/// What to press for hotkey text `current` in `words`, where `suggestion_hint` says the key
/// needs Fn held: "Press Fn + F5 …"; `None` otherwise.
fn fn_note(current: &str, words: &OsWords) -> Option<String> {
    let hotkey = Hotkey::parse(current).ok().flatten()?;
    suggestion_hint(&hotkey, words)?;
    Some(t!("settings.hotkeys.fn_note", key = shown(&hotkey)))
}

/// The key the desktop gave `owner`, with the way to ask again or to add Toolcrab to the apps
/// menu; at the edge the button that opens the desktop's place for changing it, where there is
/// one.
fn assigned_field(owner: &'static str, cx: &App) -> AnyElement {
    let shown = assigned(status(cx), owner);
    let key = shown.key.unwrap_or_else(|| t!("settings.hotkeys.none"));
    h_flex()
        .gap_2()
        .items_center()
        .child(div().text_sm().child(key))
        .when(can_install(cx), |row| {
            row.child(
                Button::new(SharedString::from(format!("hotkeys-set-up-{owner}")))
                    .label(t!("settings.hotkeys.set_up"))
                    .small()
                    .tooltip(t!("settings.hotkeys.set_up_tooltip"))
                    .on_click(|_, _, cx| install(cx)),
            )
        })
        .when(shown.ask, |row| {
            row.child(
                Button::new(SharedString::from(format!("hotkeys-ask-{owner}")))
                    .label(t!("settings.hotkeys.assign"))
                    .small()
                    .on_click(|_, _, cx| ask_again(cx)),
            )
        })
        .when(can_configure(cx), |row| {
            row.child(
                Button::new(SharedString::from(format!("hotkeys-change-{owner}")))
                    .label(t!("settings.hotkeys.change"))
                    .small()
                    .tooltip(t!("settings.hotkeys.change_tooltip"))
                    .on_click(|_, _, cx| configure(cx)),
            )
        })
        .into_any_element()
}

/// The recording row: from the edge in, Record, the key caps (a click records too), Clear
/// while a key is set, the suggestions; under them why the key does not work, or while
/// listening why a press was refused.
fn recorder(
    owner: &'static str,
    setting: &'static str,
    configured: &str,
    current: &str,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let listening = is_listening(cx, owner);
    if listening {
        end_with_row(owner, window, cx);
    }
    let id = |part: &str| SharedString::from(format!("hotkey-{part}-{owner}"));
    let hotkey = Hotkey::parse(current).ok().flatten();
    let value = if listening {
        div()
            .px_2()
            .py_0p5()
            .rounded(cx.theme().radius)
            .border_1()
            .border_color(cx.theme().ring)
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child(t!("settings.hotkeys.press_keys"))
            .into_any_element()
    } else {
        match &hotkey {
            Some(hotkey) => caps(hotkey),
            None => div()
                .text_sm()
                .child(configured.to_string())
                .into_any_element(),
        }
    };
    let value = div()
        .id(id("value"))
        .cursor_pointer()
        .child(value)
        .on_click(move |_, window, cx| {
            if !is_listening(cx, owner) {
                listen(owner, setting, window, cx);
            }
        });
    let record = Button::new(id("record"))
        .label(t!("settings.hotkeys.record"))
        .small()
        .selected(listening)
        .on_click(move |_, window, cx| {
            if is_listening(cx, owner) {
                stop(cx);
            } else {
                listen(owner, setting, window, cx);
            }
        });
    let mut controls = h_flex().gap_2().items_center();
    if !listening {
        let offered = suggestions(owner, current, &crate::i18n::words(), bound(cx));
        if !offered.is_empty() {
            controls = controls.child(suggestions_button(owner, setting, offered));
        }
        if !current.trim().is_empty() {
            controls = controls.child(
                Button::new(id("clear"))
                    .label(t!("settings.hotkeys.clear"))
                    .small()
                    .ghost()
                    .on_click(move |_, _, cx| host::store(setting, Value::from(""), cx)),
            );
        }
    }
    let line = if listening {
        refused(cx, owner)
    } else {
        problem(cx, owner, current).map(|problem| {
            let shown = hotkey
                .as_ref()
                .map_or_else(|| current.trim().to_string(), shown);
            format!("{shown} — {}", t!(problem.text_key()))
        })
    };
    let danger = cx.theme().danger;
    v_flex()
        .id(id("recorder"))
        .items_end()
        .gap_1()
        .on_mouse_down_out(move |_, _, cx| stop_listening(owner, cx))
        .child(controls.child(value).child(record))
        .children(line.map(|line| div().text_xs().text_color(danger).child(line)))
        .into_any_element()
}

/// The menu of `offered` combinations, each with its `suggestion_hint` muted after it;
/// choosing one stores it in `setting`.
fn suggestions_button(
    owner: &'static str,
    setting: &'static str,
    offered: Vec<Hotkey>,
) -> impl IntoElement {
    Button::new(SharedString::from(format!("hotkey-suggestions-{owner}")))
        .label(t!("settings.hotkeys.suggestions"))
        .small()
        .ghost()
        .dropdown_menu(move |menu, _, _| {
            let words = crate::i18n::words();
            offered.iter().fold(menu, |menu, hotkey| {
                let text = hotkey.text(&words);
                let label = shown(hotkey);
                let item = match suggestion_hint(hotkey, &words) {
                    Some(hint) => PopupMenuItem::element(move |_, cx| {
                        h_flex().gap_2().child(label.clone()).child(
                            div()
                                .text_color(cx.theme().muted_foreground)
                                .child(t!(hint)),
                        )
                    }),
                    None => PopupMenuItem::new(label),
                };
                menu.item(
                    item.on_click(move |_, _, cx| {
                        host::store(setting, Value::from(text.as_str()), cx)
                    }),
                )
            })
        })
}

/// The key of the short hint shown with suggestion `hotkey` in `words`: a bare function key
/// where the keyboard sends it only with Fn held.
pub fn suggestion_hint(hotkey: &Hotkey, words: &OsWords) -> Option<&'static str> {
    let bare_function_key =
        matches!(hotkey.key, Key::Function(_)) && hotkey.modifiers == Modifiers::default();
    (bare_function_key && words.function_keys_need_fn)
        .then_some(crate::key!("settings.hotkeys.with_fn"))
}

/// The row that listens for a combination, with the interceptor that takes every key press
/// meanwhile and the watch of double taps (`watch_taps`; none where double taps do not exist),
/// and the row whose last press was refused, with the line that says why.
#[derive(Default)]
struct Recorder {
    listening: Option<(&'static str, Subscription, Option<TapWatch>)>,
    refused: Option<(&'static str, String)>,
}

type TapWatch = Box<dyn Hotkeys>;

impl Global for Recorder {}

fn is_listening(cx: &App, owner: &str) -> bool {
    cx.try_global::<Recorder>()
        .and_then(|recorder| recorder.listening.as_ref())
        .is_some_and(|(listening, ..)| *listening == owner)
}

/// Whether a row listens for a combination, the app's hotkeys unregistered meanwhile.
pub fn recording(cx: &App) -> bool {
    cx.try_global::<Recorder>()
        .is_some_and(|recorder| recorder.listening.is_some())
}

fn refused(cx: &App, owner: &str) -> Option<String> {
    let (refused, line) = cx.try_global::<Recorder>()?.refused.as_ref()?;
    (*refused == owner).then(|| line.clone())
}

/// Makes `owner`'s row listen: each key press of the app goes to it (no key binding, no text
/// field gets it), and a double tap of a modifier's left or right key anywhere, until a valid
/// combination is stored in `setting`, Escape, a click elsewhere or `end_with_row`.
fn listen(owner: &'static str, setting: &'static str, window: &mut Window, cx: &mut App) {
    // A registered combination never reaches the window, so the app's keys are off meanwhile.
    unregister(cx);
    let taps = watch_taps(owner, setting, cx);
    listen_with(owner, setting, taps, window, cx);
}

/// `listen` once the app's keys are off, with the double taps' watch `taps`.
fn listen_with(
    owner: &'static str,
    setting: &'static str,
    taps: Option<TapWatch>,
    window: &mut Window,
    cx: &mut App,
) {
    window.blur(cx);
    let intercept = cx.intercept_keystrokes(move |event, _, cx| {
        cx.stop_propagation();
        let recorded = recorded(&event.keystroke, &crate::i18n::words());
        // Taking it may drop this interceptor, which must not happen while it runs.
        cx.defer(move |cx| take(owner, setting, recorded, cx));
    });
    let recorder = cx.default_global::<Recorder>();
    recorder.listening = Some((owner, intercept, taps));
    recorder.refused = None;
    cx.refresh_windows();
}

/// The double taps a listening row records, each by the id its watch reports.
const RECORDED_TAPS: [(&str, ModifierKey, KeySide); 8] = [
    ("left_option", ModifierKey::Option, KeySide::Left),
    ("right_option", ModifierKey::Option, KeySide::Right),
    ("left_control", ModifierKey::Control, KeySide::Left),
    ("right_control", ModifierKey::Control, KeySide::Right),
    ("left_shift", ModifierKey::Shift, KeySide::Left),
    ("right_shift", ModifierKey::Shift, KeySide::Right),
    ("left_command", ModifierKey::Command, KeySide::Left),
    ("right_command", ModifierKey::Command, KeySide::Right),
];

/// The double tap `RECORDED_TAPS` names `id`.
fn recorded_tap(id: &str) -> Option<Hotkey> {
    let &(_, key, side) = RECORDED_TAPS.iter().find(|(known, ..)| *known == id)?;
    Some(Hotkey {
        modifiers: Modifiers::default(),
        key: Key::Twice(key, Some(side)),
    })
}

/// The requests of the double taps a listening row watches: none where they are not
/// `offered`, so no hotkeys are registered for it there.
fn tap_requests(offered: bool) -> Vec<HotkeyRequest> {
    if !offered {
        return Vec::new();
    }
    RECORDED_TAPS
        .iter()
        .map(|&(id, ..)| HotkeyRequest {
            id,
            description: id.into(),
            preferred: recorded_tap(id),
        })
        .collect()
}

/// Registers a watch of each double tap of `tap_requests` that `owner`'s listening row takes
/// (into `setting`) until the result is dropped; `None` when there is none to watch.
fn watch_taps(owner: &'static str, setting: &'static str, cx: &mut App) -> Option<TapWatch> {
    use futures::StreamExt;
    let requests = tap_requests(toolcrab_platform::double_tap_offered());
    if requests.is_empty() {
        return None;
    }
    let (sender, mut tapped) = futures::channel::mpsc::unbounded();
    let watch = toolcrab_platform::register_hotkeys(
        toolcrab_platform::APP_ID,
        requests,
        Box::new(move |event| {
            if let HotkeyEvent::Pressed(id) = event {
                let _ = sender.unbounded_send(id);
            }
        }),
    );
    cx.spawn(async move |cx| {
        while let Some(id) = tapped.next().await {
            if let Some(hotkey) = recorded_tap(id) {
                let text = hotkey.text(&crate::i18n::words());
                cx.update(|cx| take(owner, setting, Recorded::Text(text), cx));
            }
        }
    })
    .detach();
    Some(watch)
}

/// What `owner`'s listening row does with a press: a refused one keeps it listening.
fn take(owner: &'static str, setting: &'static str, recorded: Recorded, cx: &mut App) {
    if !is_listening(cx, owner) {
        return;
    }
    let line = match recorded {
        Recorded::Waiting => return,
        Recorded::Cancel => return stop(cx),
        Recorded::Refused(reason) => t!(reason),
        Recorded::Text(text) => match Hotkey::parse(&text) {
            Ok(Some(hotkey)) if used_by_other(owner, &hotkey, bound(cx)) => format!(
                "{} — {}",
                shown(&hotkey),
                t!(HotkeyProblem::Duplicate.text_key())
            ),
            _ => return save(setting, text, cx),
        },
    };
    cx.default_global::<Recorder>().refused = Some((owner, line));
    cx.refresh_windows();
}

/// Ties `owner`'s listening to its row in `window`: a frame without the row (another page, the
/// window closed or released) or the window no longer active ends it without a change. Called
/// while the row listens, each time it is drawn.
fn end_with_row(owner: &'static str, window: &mut Window, cx: &mut App) {
    let key = SharedString::from(format!("hotkey-listening-{owner}"));
    window.use_keyed_state(key, cx, |window, cx| {
        if !window.is_window_active() {
            cx.defer(move |cx| stop_listening(owner, cx));
        }
        cx.on_release(move |_, cx| cx.defer(move |cx| stop_listening(owner, cx)))
            .detach();
        cx.observe_window_activation(window, move |_, window, cx| {
            if !window.is_window_active() {
                cx.defer(move |cx| stop_listening(owner, cx));
            }
        })
    });
}

/// `stop` when `owner`'s row is the one listening.
fn stop_listening(owner: &str, cx: &mut App) {
    if is_listening(cx, owner) {
        stop(cx);
    }
}

/// Ends listening without a change and registers the app's keys again.
fn stop(cx: &mut App) {
    let was_listening = recording(cx);
    cx.set_global(Recorder::default());
    if was_listening {
        rebind(cx);
    }
    cx.refresh_windows();
}

/// Ends listening and stores `text` in `setting`, whose `live` registers the keys again.
fn save(setting: &'static str, text: String, cx: &mut App) {
    cx.set_global(Recorder::default());
    host::store(setting, Value::from(text), cx);
    if !cx.has_global::<Registered>() {
        // The store was refused (logged), so nothing registered the keys.
        rebind(cx);
    }
    cx.refresh_windows();
}

/// What a key press means to a listening row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Recorded {
    /// A modifier alone: keep listening.
    Waiting,
    /// Escape: stop without a change.
    Cancel,
    /// Not a hotkey; the key of the text that says why.
    Refused(&'static str),
    /// The setting's text of the combination (`Hotkey::text`).
    Text(String),
}

/// What `keystroke` records, written with `words`; what `Hotkey::parse` refuses is refused.
/// The Fn modifier is left out: macOS sets it for every function and arrow key.
pub fn recorded(keystroke: &Keystroke, words: &OsWords) -> Recorded {
    let key = keystroke.key.to_lowercase();
    match key.as_str() {
        "escape" => return Recorded::Cancel,
        "shift" | "control" | "alt" | "platform" | "function" => return Recorded::Waiting,
        _ => {}
    }
    let alone = match Hotkey::parse(&format!("ctrl+{key}")) {
        Ok(Some(alone)) if !matches!(alone.key, Key::Twice(..)) => alone,
        _ => return Recorded::Refused(crate::key!("settings.hotkeys.unsupported_key")),
    };
    let held = keystroke.modifiers;
    let hotkey = Hotkey {
        modifiers: Modifiers {
            command: held.platform,
            shift: held.shift,
            option: held.alt,
            control: held.control,
        },
        key: alone.key,
    };
    let text = hotkey.text(words);
    match Hotkey::parse(&text) {
        Ok(Some(_)) => Recorded::Text(text),
        _ => Recorded::Refused(crate::key!("settings.hotkeys.needs_modifier")),
    }
}

/// The keystroke of hotkey text `text`, for key caps; `None` for no hotkey or a bad text.
pub fn keystroke(text: &str) -> Option<Keystroke> {
    Hotkey::parse(text)
        .ok()
        .flatten()
        .map(|hotkey| stroke(&hotkey))
}

/// `hotkey` as text: its key caps (`Kbd::format`), a double tap as the modifier and "twice",
/// with its side when it has one.
pub fn shown(hotkey: &Hotkey) -> String {
    let caps = Kbd::format(&stroke(hotkey));
    let Key::Twice(_, side) = hotkey.key else {
        return caps;
    };
    let (before, after) = twice_words(side);
    [before, caps, after]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The words before and after the modifier's cap of a double tap on `side` (`None`: either).
fn twice_words(side: Option<KeySide>) -> (String, String) {
    const CAP: &str = "\u{1}";
    let text = match side {
        None => return (String::new(), t!("settings.hotkeys.twice")),
        Some(KeySide::Left) => t!("settings.hotkeys.left_twice", key = CAP),
        Some(KeySide::Right) => t!("settings.hotkeys.right_twice", key = CAP),
    };
    let (before, after) = text.split_once(CAP).unwrap_or((&text, ""));
    (before.trim().to_string(), after.trim().to_string())
}

/// Hotkey text `text` as `shown` writes it; `None` when blank, the text itself when it does not
/// parse.
pub fn shown_text(text: &str) -> Option<String> {
    match Hotkey::parse(text) {
        Ok(Some(hotkey)) => Some(shown(&hotkey)),
        Ok(None) => None,
        Err(_) => Some(text.trim().to_string()),
    }
}

/// `hotkey`'s key caps; a double tap's modifier cap is worded as `shown` words it.
fn caps(hotkey: &Hotkey) -> AnyElement {
    let cap = Kbd::new(stroke(hotkey)).outline();
    let Key::Twice(_, side) = hotkey.key else {
        return cap.into_any_element();
    };
    let (before, after) = twice_words(side);
    let words = |text: String| (!text.is_empty()).then(|| div().text_sm().child(text));
    h_flex()
        .gap_1()
        .items_center()
        .children(words(before))
        .child(cap)
        .children(words(after))
        .into_any_element()
}

/// The keystroke of `hotkey`'s caps; a double tap is its modifier alone, as the key.
fn stroke(hotkey: &Hotkey) -> Keystroke {
    let key = match hotkey.key {
        Key::Letter(letter) => letter.to_string(),
        Key::Digit(digit) => digit.to_string(),
        Key::Function(number) => format!("f{number}"),
        Key::Space => "space".into(),
        Key::Escape => "escape".into(),
        Key::Twice(modifier, _) => match modifier {
            ModifierKey::Option => "alt",
            ModifierKey::Control => "ctrl",
            ModifierKey::Shift => "shift",
            ModifierKey::Command => "cmd",
            ModifierKey::Fn => "fn",
        }
        .into(),
    };
    Keystroke {
        modifiers: gpui::Modifiers {
            control: hotkey.modifiers.control,
            alt: hotkey.modifiers.option,
            shift: hotkey.modifiers.shift,
            platform: hotkey.modifiers.command,
            function: false,
        },
        key,
        key_char: None,
    }
}

/// Whether an owner in `bound` other than `owner` has a combination that overlaps `hotkey`'s
/// (`Hotkey::overlaps`).
fn used_by_other(owner: &str, hotkey: &Hotkey, bound: &[(&'static str, String)]) -> bool {
    bound.iter().any(|(other, text)| {
        *other != owner
            && Hotkey::parse(text)
                .ok()
                .flatten()
                .is_some_and(|other| other.overlaps(hotkey))
    })
}

/// `owner`'s suggestions in `words`, without the one `current` is and those another owner in
/// `bound` has.
pub fn suggestions(
    owner: &str,
    current: &str,
    words: &OsWords,
    bound: &[(&'static str, String)],
) -> Vec<Hotkey> {
    let current = Hotkey::parse(current).ok().flatten();
    words
        .hotkey_suggestions
        .iter()
        .filter(|(known, _)| *known == owner)
        .flat_map(|(_, texts)| texts.iter())
        .filter_map(|text| Hotkey::parse(text).ok().flatten())
        .filter(|hotkey| Some(*hotkey) != current && !used_by_other(owner, hotkey, bound))
        .collect()
}

/// A hotkey setting as the registry keeps it: applied at once where Toolcrab registers the
/// keys; where the desktop assigns them, proposed to it at the next start.
pub fn when_applied(spec: SettingSpec) -> SettingSpec {
    if crate::i18n::words().desktop_assigns_hotkeys {
        spec.restart("after Toolcrab restarts")
    } else {
        spec
    }
}

/// `text`, with what kept it from registering.
fn configured_text(text: &str, problem: Option<HotkeyProblem>) -> Div {
    let shown = match problem {
        Some(problem) => format!("{text} — {}", t!(problem.text_key())),
        None => text.to_string(),
    };
    div().text_sm().child(shown)
}

/// The description of a hotkey row: where the desktop assigns the keys, where to change them
/// (the window shows `field`'s description for the status instead); elsewhere `own`, the key
/// of the text that says what the hotkey does.
pub fn description(own: &'static str) -> Text {
    if crate::i18n::words().desktop_assigns_hotkeys {
        Text::Key(crate::key!("settings.hotkeys.desktop_description"))
    } else {
        Text::Key(own)
    }
}

/// The description of a hotkey setting for the CLI and agents: `$text`, plus, where the desktop
/// assigns the keys, that the setting is only the key proposed the first time.
#[macro_export]
macro_rules! hotkey_setting_description {
    ($text:literal) => {
        if $crate::i18n::words().desktop_assigns_hotkeys {
            concat!(
                $text,
                " On this desktop it is only the key Toolcrab proposes; the desktop assigns the \
                 key and keeps it."
            )
        } else {
            $text
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(state: HotkeysState) -> HotkeysStatus {
        HotkeysStatus {
            state,
            bindings: vec![
                (
                    "open",
                    HotkeyBinding::Active {
                        shown: Some("Shift+Super+T".into()),
                    },
                ),
                ("island", HotkeyBinding::Unassigned),
                (
                    "clipboard",
                    HotkeyBinding::Failed {
                        message: "taken".into(),
                        taken: true,
                    },
                ),
            ],
        }
    }

    #[test]
    fn a_key_is_working_only_while_its_owner_has_it() {
        let ready = |binding| HotkeysStatus {
            state: HotkeysState::Ready,
            bindings: vec![("island", HotkeyBinding::Unassigned), ("open", binding)],
        };
        let working = |status: &HotkeysStatus, text| working_in(Some(status), "open", text);
        let desktop = ready(HotkeyBinding::Active {
            shown: Some("Shift+Super+T".into()),
        });
        assert_eq!(
            working(&desktop, "ctrl+opt+cmd+t").as_deref(),
            Some("Shift+Super+T"),
            "the desktop's key wins over the configured one"
        );
        let asked = ready(HotkeyBinding::Active { shown: None });
        assert_eq!(
            working(&asked, " cmd+shift+t "),
            shown_text("cmd+shift+t"),
            "as the settings show it"
        );
        assert_eq!(working(&asked, "  "), None);
        assert_eq!(working(&ready(HotkeyBinding::Unassigned), "cmd+t"), None);
        let taken = ready(HotkeyBinding::Failed {
            message: "taken".into(),
            taken: true,
        });
        assert_eq!(working(&taken, "cmd+shift+t"), None);
        for state in [
            HotkeysState::Pending,
            HotkeysState::Cancelled,
            HotkeysState::Failed("no bus".into()),
        ] {
            let stopped = HotkeysStatus {
                state,
                ..desktop.clone()
            };
            assert_eq!(working(&stopped, "cmd+shift+t"), None, "{stopped:?}");
        }
        assert_eq!(working_in(None, "open", "cmd+t"), None, "none registered");
        assert_eq!(
            working_in(Some(&desktop), "audio", "cmd+t"),
            None,
            "an owner the status does not know"
        );
    }

    fn nothing(problem: Option<&'static str>, ask: bool) -> Assigned {
        Assigned {
            key: None,
            problem,
            ask,
        }
    }

    #[test]
    fn a_row_shows_the_key_the_desktop_gave_while_the_hotkeys_work() {
        for state in [HotkeysState::Ready, HotkeysState::Pending] {
            let now = status(state);
            assert_eq!(
                assigned(Some(&now), "open").key.as_deref(),
                Some("Shift+Super+T")
            );
            assert_eq!(assigned(Some(&now), "island"), nothing(None, false));
            assert_eq!(assigned(Some(&now), "clipboard"), nothing(None, false));
            assert_eq!(
                assigned(Some(&now), "stranger"),
                nothing(None, false),
                "an id the status does not know"
            );
        }
        let asked = HotkeysStatus {
            state: HotkeysState::Ready,
            bindings: vec![("open", HotkeyBinding::Active { shown: None })],
        };
        assert_eq!(
            assigned(Some(&asked), "open"),
            nothing(None, false),
            "a key not worded by the desktop is none of its"
        );
        assert_eq!(
            assigned(None, "open"),
            nothing(None, false),
            "none registered"
        );
    }

    #[test]
    fn a_row_says_why_no_key_is_set_and_offers_to_ask_again_where_asking_can_help() {
        const DISMISSED: &str = "settings.hotkeys.dismissed";
        let cancelled = status(HotkeysState::Cancelled);
        assert_eq!(
            assigned(Some(&cancelled), "open"),
            nothing(Some(DISMISSED), true)
        );
        assert_eq!(
            assigned(Some(&cancelled), "island"),
            nothing(Some(DISMISSED), true)
        );
        for reason in ["no bus", ""] {
            let failed = status(HotkeysState::Failed(reason.into()));
            assert_eq!(
                assigned(Some(&failed), "open"),
                nothing(Some("settings.hotkeys.failed"), true),
                "a failure, also without a reason, offers to ask again"
            );
        }
        for (state, problem) in [
            (
                HotkeysState::DesktopFileMissing,
                "settings.hotkeys.desktop_file_missing",
            ),
            (HotkeysState::Unsupported, "settings.hotkeys.unsupported"),
        ] {
            let now = status(state);
            assert_eq!(
                assigned(Some(&now), "open"),
                nothing(Some(problem), false),
                "asking again cannot help"
            );
        }
    }

    #[test]
    fn the_description_says_what_the_row_offers_and_why_no_key_works() {
        let working = nothing(None, false);
        let cancelled = assigned(Some(&status(HotkeysState::Cancelled)), "open");
        let missing = assigned(Some(&status(HotkeysState::DesktopFileMissing)), "open");
        let failed = assigned(Some(&status(HotkeysState::Failed("no bus".into()))), "open");
        let unsupported = assigned(Some(&status(HotkeysState::Unsupported)), "open");
        const ASSIGNS: &str = "settings.hotkeys.desktop_assigns";
        const WHERE: &str = "settings.hotkeys.desktop_description";
        const MISSING: &str = "settings.hotkeys.desktop_file_missing";
        const SET_UP: &str = "settings.hotkeys.set_up_description";
        assert_eq!(desktop_description(&working, false, true), [ASSIGNS]);
        assert_eq!(
            desktop_description(&cancelled, false, true),
            ["settings.hotkeys.dismissed"],
            "a closed dialog says so, also with “Change…”"
        );
        assert_eq!(
            desktop_description(&working, false, false),
            [WHERE],
            "no button: the text says where to change it"
        );
        assert_eq!(
            desktop_description(&missing, true, false),
            [MISSING, SET_UP]
        );
        assert_eq!(
            desktop_description(&missing, false, false),
            [MISSING],
            "no “Set up…” offered, none named"
        );
        assert_eq!(
            desktop_description(&failed, false, true),
            ["settings.hotkeys.failed"],
            "the failure, also with “Change…”"
        );
        assert_eq!(
            desktop_description(&unsupported, false, false),
            ["settings.hotkeys.unsupported"]
        );
    }

    #[test]
    fn the_desktop_texts_are_full_sentences_in_every_language() {
        for key in [
            "settings.hotkeys.none",
            "settings.hotkeys.assign",
            "settings.hotkeys.change",
            "settings.hotkeys.change_tooltip",
            "settings.hotkeys.set_up",
            "settings.hotkeys.set_up_tooltip",
            "settings.hotkeys.set_up_description",
            "settings.hotkeys.desktop_assigns",
            "settings.hotkeys.desktop_description",
            "settings.hotkeys.desktop_file_missing",
            "settings.hotkeys.unsupported",
            "settings.hotkeys.failed",
            "settings.hotkeys.dismissed",
        ] {
            for language in crate::i18n::LANGUAGES {
                let text = crate::i18n::text_in(language.code, key, &[]);
                assert!(
                    !text.is_empty() && text != key,
                    "{key} in {}",
                    language.code
                );
            }
        }
        for key in [
            "settings.hotkeys.set_up_description",
            "settings.hotkeys.desktop_assigns",
            "settings.hotkeys.desktop_file_missing",
            "settings.hotkeys.unsupported",
            "settings.hotkeys.failed",
            "settings.hotkeys.dismissed",
        ] {
            for language in crate::i18n::LANGUAGES {
                let text = crate::i18n::text_in(language.code, key, &[]);
                let first = text.chars().find(|c| c.is_alphabetic());
                assert!(
                    first.is_some_and(|c| !c.is_lowercase()) && text.ends_with(['.', '。']),
                    "{key} in {} reads as a sentence: {text}",
                    language.code
                );
            }
        }
    }

    #[test]
    fn a_problem_is_shown_only_for_the_text_that_was_tried() {
        let mut problems = Problems::default();
        assert_eq!(problems.get("island", ""), None, "nothing tried");
        problems.set("island", " cmd+shift+k ", Some(HotkeyProblem::Taken));
        assert_eq!(
            problems.get("island", "cmd+shift+k"),
            Some(HotkeyProblem::Taken)
        );
        assert_eq!(
            problems.get("island", "cmd+shift+k  "),
            Some(HotkeyProblem::Taken)
        );
        assert_eq!(problems.get("island", "cmd+shift+j"), None, "changed since");
        assert_eq!(problems.get("island", "CMD+SHIFT+K"), None);
        assert_eq!(problems.get("island", ""), None, "removed since");
        assert_eq!(
            problems.get("clipboard", "cmd+shift+k"),
            None,
            "other owner"
        );
        problems.set("island", "cmd+shift+k", None);
        assert_eq!(
            problems.get("island", "cmd+shift+k"),
            None,
            "registered later"
        );
    }

    #[test]
    fn every_hotkey_problem_has_its_text_in_every_language() {
        for (problem, english) in [
            (
                HotkeyProblem::Taken,
                "another app already uses this combination.",
            ),
            (
                HotkeyProblem::Duplicate,
                "another Toolcrab hotkey already uses this combination.",
            ),
        ] {
            let key = problem.text_key();
            assert_eq!(crate::i18n::text_in("en", key, &[]), english);
            for language in crate::i18n::LANGUAGES {
                let text = crate::i18n::text_in(language.code, key, &[]);
                assert!(
                    !text.is_empty() && text != key,
                    "{key} in {}",
                    language.code
                );
            }
        }
    }

    use toolcrab_platform::os_words::{LINUX, MACOS, WINDOWS};

    fn press(key: &str, [control, alt, shift, platform]: [bool; 4]) -> Keystroke {
        Keystroke {
            modifiers: gpui::Modifiers {
                control,
                alt,
                shift,
                platform,
                function: false,
            },
            key: key.into(),
            key_char: None,
        }
    }

    const NONE: [bool; 4] = [false; 4];
    const CTRL_OPT: [bool; 4] = [true, true, false, false];
    const NEEDS_MODIFIER: &str = "settings.hotkeys.needs_modifier";
    const UNSUPPORTED: &str = "settings.hotkeys.unsupported_key";

    fn text(text: &str) -> Recorded {
        Recorded::Text(text.into())
    }

    #[test]
    fn a_press_records_every_modifier_set_with_every_kind_of_key() {
        for words in [MACOS, WINDOWS, LINUX] {
            for bits in 0..16_u8 {
                let held = [bits & 1 != 0, bits & 2 != 0, bits & 4 != 0, bits & 8 != 0];
                let [control, alt, _, platform] = held;
                for key in ["a", "z", "0", "9", "space", "f1", "f20"] {
                    let recorded = recorded(&press(key, held), &words);
                    if control || alt || platform || key.starts_with('f') {
                        let Recorded::Text(written) = &recorded else {
                            panic!("{key} {held:?}: {recorded:?}");
                        };
                        let hotkey = Hotkey::parse(written).unwrap().unwrap();
                        assert_eq!(hotkey.text(&words), *written, "in the OS's form");
                        assert_eq!(keystroke(written), Some(press(key, held)), "and back");
                    } else {
                        assert_eq!(
                            recorded,
                            Recorded::Refused(NEEDS_MODIFIER),
                            "{key} {held:?}"
                        );
                    }
                }
            }
        }
        assert_eq!(
            recorded(&press("d", [true, true, false, true]), &MACOS),
            text("ctrl+opt+cmd+d")
        );
        assert_eq!(
            recorded(&press("d", [true, true, true, false]), &WINDOWS),
            text("ctrl+alt+shift+d")
        );
        assert_eq!(
            recorded(&press("space", CTRL_OPT), &WINDOWS),
            text("ctrl+alt+space")
        );
        assert_eq!(
            recorded(&press("t", [false, false, true, true]), &LINUX),
            text("shift+super+t")
        );
    }

    #[test]
    fn a_letter_digit_or_space_without_cmd_opt_or_ctrl_is_refused_a_function_key_is_not() {
        for key in ["a", "5", "space"] {
            assert_eq!(
                recorded(&press(key, NONE), &MACOS),
                Recorded::Refused(NEEDS_MODIFIER),
                "{key} alone"
            );
            assert_eq!(
                recorded(&press(key, [false, false, true, false]), &MACOS),
                Recorded::Refused(NEEDS_MODIFIER),
                "shift+{key}"
            );
        }
        assert_eq!(recorded(&press("f5", NONE), &MACOS), text("f5"));
        assert_eq!(
            recorded(&press("f12", [false, false, true, false]), &MACOS),
            text("shift+f12")
        );
    }

    #[test]
    fn a_modifier_alone_keeps_listening_and_escape_cancels() {
        for key in ["shift", "control", "alt", "platform", "function"] {
            assert_eq!(
                recorded(&press(key, NONE), &MACOS),
                Recorded::Waiting,
                "{key}"
            );
            assert_eq!(
                recorded(&press(key, [true, true, true, true]), &MACOS),
                Recorded::Waiting,
                "{key} with the others held"
            );
        }
        assert_eq!(recorded(&press("escape", NONE), &MACOS), Recorded::Cancel);
        assert_eq!(
            recorded(&press("escape", CTRL_OPT), &WINDOWS),
            Recorded::Cancel,
            "with modifiers too"
        );
    }

    #[test]
    fn keys_a_hotkey_cannot_have_are_refused_whatever_is_held() {
        for key in [
            "left",
            "up",
            "enter",
            "tab",
            "backspace",
            "delete",
            "home",
            ";",
            "-",
            "+",
            "=",
            ",",
            "f0",
            "f21",
            "é",
            "ж",
            "",
            "capslock",
        ] {
            assert_eq!(
                recorded(&press(key, CTRL_OPT), &MACOS),
                Recorded::Refused(UNSUPPORTED),
                "{key:?}"
            );
            assert_eq!(
                recorded(&press(key, NONE), &WINDOWS),
                Recorded::Refused(UNSUPPORTED),
                "{key:?} alone"
            );
        }
    }

    #[test]
    fn an_upper_case_key_and_the_fn_flag_record_as_the_plain_key() {
        assert_eq!(recorded(&press("D", CTRL_OPT), &MACOS), text("ctrl+opt+d"));
        assert_eq!(recorded(&press("F5", NONE), &MACOS), text("f5"));
        assert_eq!(
            recorded(&press("SPACE", CTRL_OPT), &MACOS),
            text("ctrl+opt+space")
        );
        let mut with_fn = press("f5", NONE);
        with_fn.modifiers.function = true;
        assert_eq!(
            recorded(&with_fn, &MACOS),
            text("f5"),
            "macOS sets Fn for F-keys"
        );
        let mut typed = press("s", CTRL_OPT);
        typed.key_char = Some("ß".into());
        assert_eq!(
            recorded(&typed, &MACOS),
            text("ctrl+opt+s"),
            "the key, not what it types"
        );
    }

    #[test]
    fn a_text_shows_as_its_keystroke_and_no_or_a_bad_text_as_none() {
        assert_eq!(
            keystroke("ctrl+opt+cmd+v"),
            Some(press("v", [true, true, false, true]))
        );
        assert_eq!(
            keystroke(" Shift+Super+T "),
            Some(press("t", [false, false, true, true])),
            "any way the parser reads"
        );
        assert_eq!(keystroke("f20"), Some(press("f20", NONE)));
        for text in ["", "  ", "shift+v", "cmd+", "cmd+enter", "cmd+v+b"] {
            assert_eq!(keystroke(text), None, "{text:?}");
        }
    }

    fn bound(set: &[(&'static str, &str)]) -> Vec<(&'static str, String)> {
        set.iter()
            .map(|(id, text)| (*id, text.to_string()))
            .collect()
    }

    fn written(hotkeys: Vec<Hotkey>, words: &OsWords) -> Vec<String> {
        hotkeys.iter().map(|hotkey| hotkey.text(words)).collect()
    }

    #[test]
    fn suggestions_leave_out_what_another_owner_has_and_the_current_key() {
        let free = suggestions("dictation", "", &MACOS, &[]);
        assert_eq!(
            written(free, &MACOS),
            [
                "f5",
                "ctrl+ctrl",
                "opt+opt",
                "right_cmd+right_cmd",
                "ctrl+opt+cmd+d",
                "ctrl+opt+cmd+space",
                "ctrl+opt+d"
            ]
        );
        let used = bound(&[
            ("clipboard", "ctrl+opt+cmd+v"),
            ("island", "cmd+opt+ctrl+SPACE"),
            ("dictation", "ctrl+opt+d"),
        ]);
        assert_eq!(
            written(
                suggestions("dictation", "ctrl+opt+d", &MACOS, &used),
                &MACOS
            ),
            [
                "f5",
                "ctrl+ctrl",
                "opt+opt",
                "right_cmd+right_cmd",
                "ctrl+opt+cmd+d"
            ],
            "another's however written, and its own current one"
        );
        assert_eq!(
            written(suggestions("dictation", "f5", &MACOS, &used), &MACOS),
            [
                "ctrl+ctrl",
                "opt+opt",
                "right_cmd+right_cmd",
                "ctrl+opt+cmd+d",
                "ctrl+opt+d"
            ],
            "its own registered key is not another's"
        );
        assert_eq!(
            written(
                suggestions(
                    "dictation",
                    "alt+option",
                    &MACOS,
                    &bound(&[("island", "control+ctrl")])
                ),
                &MACOS
            ),
            [
                "f5",
                "right_cmd+right_cmd",
                "ctrl+opt+cmd+d",
                "ctrl+opt+cmd+space",
                "ctrl+opt+d"
            ],
            "a double tap however written: its own and another's"
        );
        assert_eq!(
            written(suggestions("dictation", "", &WINDOWS, &[]), &WINDOWS),
            ["ctrl+ctrl", "ctrl+alt+shift+d", "ctrl+alt+shift+space"]
        );
        assert_eq!(
            written(suggestions("clipboard", "", &WINDOWS, &[]), &WINDOWS),
            ["ctrl+alt+shift+v"]
        );
        assert!(
            suggestions("clipboard", "ctrl+opt+cmd+v", &MACOS, &[]).is_empty(),
            "its only one is its key already: no menu"
        );
        assert_eq!(
            written(
                suggestions("dictation", "", &MACOS, &bound(&[("island", "F5")])),
                &MACOS
            ),
            [
                "ctrl+ctrl",
                "opt+opt",
                "right_cmd+right_cmd",
                "ctrl+opt+cmd+d",
                "ctrl+opt+cmd+space",
                "ctrl+opt+d"
            ],
            "a bare function key another has"
        );
        let right_cmd_twice = |current: &str, other: &str| {
            written(
                suggestions("dictation", current, &MACOS, &bound(&[("island", other)])),
                &MACOS,
            )
            .contains(&"right_cmd+right_cmd".to_string())
        };
        assert!(right_cmd_twice("", ""), "free");
        assert!(
            !right_cmd_twice("right_command+right_cmd", ""),
            "its current key"
        );
        assert!(
            right_cmd_twice("left_cmd+left_cmd", ""),
            "its current key is the left one"
        );
        assert!(
            !right_cmd_twice("", "right_cmd+right_cmd"),
            "another's, same side"
        );
        assert!(
            !right_cmd_twice("", "command+cmd"),
            "another's, either side"
        );
        assert!(
            right_cmd_twice("", "left_cmd+left_cmd"),
            "another's, the left one"
        );
        let all = bound(&[
            ("island", "f5"),
            ("open", "opt+opt"),
            ("island", "cmd+cmd"),
            ("clipboard", "ctrl+ctrl"),
            ("open", "ctrl+opt+cmd+d"),
            ("island", "ctrl+opt+cmd+space"),
            ("clipboard", "ctrl+opt+d"),
        ]);
        assert!(
            suggestions("dictation", "", &MACOS, &all).is_empty(),
            "all taken"
        );
        assert!(suggestions("stranger", "", &MACOS, &[]).is_empty());
        assert!(
            suggestions("dictation", "", &LINUX, &[]).is_empty(),
            "the desktop picks the keys"
        );
    }

    #[test]
    fn only_a_bare_function_key_on_macos_gets_the_fn_hint() {
        let hint = |text: &str, words: &OsWords| {
            suggestion_hint(&Hotkey::parse(text).unwrap().unwrap(), words)
        };
        for bare in ["f1", "f5", "f12", "f20"] {
            assert_eq!(
                hint(bare, &MACOS),
                Some("settings.hotkeys.with_fn"),
                "{bare}"
            );
            assert_eq!(hint(bare, &WINDOWS), None, "{bare} on Windows");
            assert_eq!(hint(bare, &LINUX), None, "{bare} on Linux");
        }
        for held in ["shift+f5", "ctrl+f5", "opt+f5", "cmd+f5", "ctrl+opt+cmd+f5"] {
            assert_eq!(hint(held, &MACOS), None, "{held}: a modifier");
        }
        for other in [
            "ctrl+ctrl",
            "opt+opt",
            "ctrl+opt+d",
            "ctrl+opt+cmd+space",
            "ctrl+opt+5",
        ] {
            assert_eq!(hint(other, &MACOS), None, "{other}");
        }
        let hinted: Vec<&str> = MACOS
            .hotkey_suggestions
            .iter()
            .flat_map(|(_, texts)| texts.iter().copied())
            .filter(|text| hint(text, &MACOS).is_some())
            .collect();
        assert_eq!(hinted, ["f5"], "of the offered ones");
        assert_eq!(
            crate::i18n::text_in("en", "settings.hotkeys.with_fn", &[]),
            "press with Fn"
        );
    }

    #[test]
    fn the_row_of_a_bare_function_key_on_macos_says_to_press_it_with_fn() {
        for (current, key) in [("f1", "F1"), ("f5", "F5"), (" F12 ", "F12"), ("f20", "F20")] {
            let note = fn_note(current, &MACOS).unwrap_or_else(|| panic!("{current}: no note"));
            assert!(note.contains(&format!("Fn + {key}")), "{current}: {note}");
            assert_eq!(fn_note(current, &WINDOWS), None, "{current} on Windows");
            assert_eq!(fn_note(current, &LINUX), None, "{current} on Linux");
        }
        for none in [
            "shift+f5",
            "cmd+f5",
            "ctrl+opt+cmd+f5",
            "ctrl+opt+d",
            "ctrl+opt+5",
            "ctrl+opt+cmd+space",
            "opt+opt",
            "",
            "   ",
            "f5+f6",
            "nonsense",
        ] {
            assert_eq!(fn_note(none, &MACOS), None, "{none:?}");
        }
        assert_eq!(
            crate::i18n::text_in("en", "settings.hotkeys.fn_note", &[("key", &"F5")]),
            "Press Fn + F5: by default the F-keys work as media keys."
        );
    }

    #[test]
    fn every_suggestion_records_as_itself_and_shows_as_its_key_caps() {
        for words in [MACOS, LINUX, WINDOWS] {
            for (owner, texts) in words.hotkey_suggestions {
                for text in *texts {
                    if matches!(
                        Hotkey::parse(text),
                        Ok(Some(Hotkey {
                            key: Key::Twice(..),
                            ..
                        }))
                    ) {
                        continue;
                    }
                    let stroke = keystroke(text).unwrap();
                    assert_eq!(
                        recorded(&stroke, &words),
                        Recorded::Text(text.to_string()),
                        "{owner} on {}: the recorder takes {text}",
                        words.name
                    );
                }
            }
        }
        let f5 = keystroke("f5").unwrap();
        assert_eq!(Kbd::format(&f5), "F5");
        assert_eq!(Kbd::format(&keystroke("f12").unwrap()), "F12");
    }

    #[test]
    fn a_double_tap_shows_as_its_modifier_twice_and_unlike_any_other_suggestion() {
        let twice = |text| shown(&Hotkey::parse(text).unwrap().unwrap());
        let (option, control, shift, command) = if cfg!(target_os = "macos") {
            ("⌥", "⌃", "⇧", "⌘")
        } else {
            ("Alt", "Ctrl", "Shift", "Win")
        };
        assert_eq!(twice("opt+opt"), format!("{option} twice"));
        assert_eq!(twice("ctrl+ctrl"), format!("{control} twice"));
        assert_eq!(twice("shift+shift"), format!("{shift} twice"));
        assert_eq!(twice("cmd+cmd"), format!("{command} twice"));
        for words in [MACOS, WINDOWS] {
            let all: Vec<String> = words
                .hotkey_suggestions
                .iter()
                .flat_map(|(_, texts)| texts.iter())
                .map(|text| shown(&Hotkey::parse(text).unwrap().unwrap()))
                .collect();
            for (n, text) in all.iter().enumerate() {
                assert!(!all[..n].contains(text), "{text} twice on {}", words.name);
            }
        }
        for plain in ["opt+space", "ctrl+opt+d", "f5"] {
            assert!(!twice(plain).contains("twice"), "{plain}");
        }
    }

    #[test]
    fn a_sided_double_tap_names_its_side_and_an_unsided_one_shows_as_before() {
        let twice = |text| shown(&Hotkey::parse(text).unwrap().unwrap());
        let (option, control, shift, command) = if cfg!(target_os = "macos") {
            ("⌥", "⌃", "⇧", "⌘")
        } else {
            ("Alt", "Ctrl", "Shift", "Win")
        };
        assert_eq!(
            twice("right_cmd+right_cmd"),
            format!("Right {command} twice")
        );
        assert_eq!(twice("left_cmd+left_cmd"), format!("Left {command} twice"));
        assert_eq!(twice("left_opt+left_opt"), format!("Left {option} twice"));
        assert_eq!(
            twice("right_ctrl+right_ctrl"),
            format!("Right {control} twice")
        );
        assert_eq!(
            twice("left_shift+left_shift"),
            format!("Left {shift} twice")
        );
        assert_eq!(twice("cmd+cmd"), format!("{command} twice"));
        assert_eq!(
            shown_text(" right_alt+right_option "),
            Some(format!("Right {option} twice"))
        );
        assert_eq!(
            shown_text("left_alt+right_alt"),
            Some("left_alt+right_alt".into()),
            "mixed sides do not parse"
        );
        for side in [None, Some(KeySide::Left), Some(KeySide::Right)] {
            let (before, after) = twice_words(side);
            assert!(
                !before.contains('\u{1}') && !after.contains('\u{1}'),
                "{side:?}"
            );
            assert!(!after.is_empty(), "{side:?}: twice follows the cap");
        }
        assert_eq!(twice_words(None).0, "", "nothing before an unsided cap");
    }

    #[test]
    fn every_side_reads_around_the_cap_in_every_language() {
        for key in [
            "settings.hotkeys.left_twice",
            "settings.hotkeys.right_twice",
        ] {
            for language in crate::i18n::LANGUAGES {
                let text = crate::i18n::text_in(language.code, key, &[("key", &"\u{1}")]);
                assert_eq!(
                    text.matches('\u{1}').count(),
                    1,
                    "{key} in {} names the key once: {text}",
                    language.code
                );
                assert!(
                    text.chars().count() > 2,
                    "{key} in {}: {text}",
                    language.code
                );
            }
        }
    }

    #[test]
    fn a_recorded_double_tap_is_its_side_in_the_os_form_and_reads_back() {
        let ids: Vec<&str> = RECORDED_TAPS.iter().map(|(id, ..)| *id).collect();
        for (n, id) in ids.iter().enumerate() {
            assert!(!ids[..n].contains(id), "{id} twice");
        }
        for words in [MACOS, WINDOWS] {
            for &(id, key, side) in &RECORDED_TAPS {
                let hotkey = recorded_tap(id).unwrap();
                assert_eq!(hotkey.key, Key::Twice(key, Some(side)), "{id}");
                let text = hotkey.text(&words);
                assert_eq!(Hotkey::parse(&text), Ok(Some(hotkey)), "{text}");
            }
        }
        assert_eq!(
            recorded_tap("right_command").unwrap().text(&MACOS),
            "right_cmd+right_cmd"
        );
        assert_eq!(
            recorded_tap("left_option").unwrap().text(&WINDOWS),
            "left_alt+left_alt"
        );
        assert_eq!(recorded_tap("command"), None);
        assert_eq!(recorded_tap(""), None);
    }

    #[test]
    fn a_listening_row_watches_every_sided_double_tap_only_where_they_exist() {
        let watched = tap_requests(true);
        let ids: Vec<&str> = watched.iter().map(|request| request.id).collect();
        let known: Vec<&str> = RECORDED_TAPS.iter().map(|(id, ..)| *id).collect();
        assert_eq!(ids, known);
        for request in &watched {
            assert_eq!(
                request.preferred,
                recorded_tap(request.id),
                "{}",
                request.id
            );
            assert!(request.preferred.is_some(), "{}: no key", request.id);
        }
        assert!(tap_requests(false).is_empty(), "no portal session for taps");

        let suggests_taps = toolcrab_platform::os_words()
            .hotkey_suggestions
            .iter()
            .flat_map(|(_, texts)| texts.iter())
            .any(|text| {
                matches!(
                    Hotkey::parse(text),
                    Ok(Some(Hotkey {
                        key: Key::Twice(..),
                        ..
                    }))
                )
            });
        assert_eq!(
            suggests_taps,
            toolcrab_platform::double_tap_offered(),
            "this OS suggests a double tap exactly where it has them"
        );
    }

    #[test]
    fn a_sided_double_tap_is_used_by_another_with_its_side_or_either_side_only() {
        let right = Hotkey::parse("right_cmd+right_cmd").unwrap().unwrap();
        for (other, used) in [
            ("right_cmd+right_cmd", true),
            ("cmd+cmd", true),
            ("left_cmd+left_cmd", false),
            ("right_opt+right_opt", false),
            ("cmd+shift+v", false),
        ] {
            assert_eq!(
                used_by_other("dictation", &right, &bound(&[("island", other)])),
                used,
                "{other}"
            );
            assert!(
                !used_by_other("island", &right, &bound(&[("island", other)])),
                "its own: {other}"
            );
        }
        assert_eq!(
            written(
                suggestions(
                    "dictation",
                    "",
                    &MACOS,
                    &bound(&[("island", "right_ctrl+right_ctrl")])
                ),
                &MACOS
            ),
            [
                "f5",
                "opt+opt",
                "right_cmd+right_cmd",
                "ctrl+opt+cmd+d",
                "ctrl+opt+cmd+space",
                "ctrl+opt+d"
            ],
            "a suggestion of either side meets another's right side"
        );
    }

    #[test]
    fn hotkey_text_shows_as_key_caps_and_a_bad_one_as_written() {
        let (option, chord) = if cfg!(target_os = "macos") {
            ("⌥", "⌃⌥⌘D".to_string())
        } else {
            ("Alt", Kbd::format(&keystroke("ctrl+opt+cmd+d").unwrap()))
        };
        assert_eq!(shown_text("opt+opt"), Some(format!("{option} twice")));
        assert_eq!(shown_text("f5"), Some("F5".into()));
        assert_eq!(shown_text("ctrl+opt+cmd+d"), Some(chord));
        assert_eq!(shown_text(""), None);
        assert_eq!(shown_text("   "), None);
        assert_eq!(shown_text(" ctrl+nope "), Some("ctrl+nope".into()));
    }

    #[test]
    fn a_modifier_named_as_the_key_is_not_recorded_as_a_double_tap() {
        for key in [
            "cmd", "opt", "ctrl", "win", "super", "meta", "option", "command",
        ] {
            assert_eq!(
                recorded(&press(key, NONE), &MACOS),
                Recorded::Refused(UNSUPPORTED),
                "{key}"
            );
        }
    }

    #[test]
    fn every_owner_names_its_setting() {
        assert_eq!(setting("open"), Some("general.hotkey"));
        assert_eq!(setting("island"), Some("island.hotkey"));
        assert_eq!(setting("clipboard"), Some("clipboard.hotkey"));
        assert_eq!(setting("dictation"), Some("dictation.hotkey"));
        assert_eq!(setting("launcher"), Some("launcher.hotkey"));
        assert_eq!(setting("audio"), None);
        assert_eq!(setting(""), None);
        for (owner, _) in MACOS
            .hotkey_suggestions
            .iter()
            .chain(WINDOWS.hotkey_suggestions)
        {
            assert!(setting(owner).is_some(), "{owner}");
        }
    }

    #[test]
    fn the_recorder_texts_are_in_every_language() {
        for key in [
            "settings.hotkeys.record",
            "settings.hotkeys.press_keys",
            "settings.hotkeys.clear",
            "settings.hotkeys.suggestions",
            "settings.hotkeys.twice",
            NEEDS_MODIFIER,
            UNSUPPORTED,
        ] {
            for os in [MACOS, WINDOWS] {
                for language in crate::i18n::LANGUAGES {
                    let text = crate::i18n::text_for(language.code, &os, key, &[]);
                    assert!(
                        !text.is_empty() && !text.contains("settings.") && !text.contains("%{"),
                        "{key} in {} on {}: {text}",
                        language.code,
                        os.name
                    );
                }
            }
        }
        assert_eq!(
            crate::i18n::text_for("en", &MACOS, NEEDS_MODIFIER, &[]),
            "Add ⌘, ⌥ or ⌃: without them a letter, digit or Space would take over typing."
        );
        assert_eq!(
            crate::i18n::text_for("en", &WINDOWS, NEEDS_MODIFIER, &[]),
            "Add Ctrl or Alt: without them a letter, digit or Space would take over typing."
        );
    }

    #[test]
    fn a_hotkey_setting_applies_at_once_unless_the_desktop_assigns_the_keys() {
        let spec = when_applied(SettingSpec::new(
            "island",
            "hotkey",
            "Hotkey",
            toolcrab_core::setting::Kind::Bool,
            serde_json::json!(""),
            "x",
        ));
        let restart = crate::i18n::words()
            .desktop_assigns_hotkeys
            .then_some("after Toolcrab restarts");
        assert_eq!(spec.restart, restart);
    }

    #[test]
    fn a_hotkey_setting_says_it_is_a_proposal_only_where_the_desktop_assigns_the_keys() {
        let described = crate::hotkey_setting_description!("Opens it; empty for none.");
        if crate::i18n::words().desktop_assigns_hotkeys {
            assert_eq!(
                described,
                "Opens it; empty for none. On this desktop it is only the key Toolcrab \
                 proposes; the desktop assigns the key and keeps it."
            );
        } else {
            assert_eq!(described, "Opens it; empty for none.");
        }
    }

    mod listening {
        use gpui::{Context, Entity, Render, TestAppContext, VisualTestContext};
        use toolcrab_core::Settings;

        use super::super::*;
        use crate::host::Host;
        use crate::testing::quiet_host;

        const OWNER: &str = "open";
        const SETTING: &str = "general.hotkey";

        /// What the row's listening asked of the app.
        #[derive(Default)]
        struct Calls {
            stored: Vec<(String, Value)>,
            rebinds: usize,
        }

        impl Global for Calls {}

        fn settings(_: &App) -> &Settings {
            unreachable!("the recorder reads no settings")
        }

        fn store(name: &str, value: Value, cx: &mut App) {
            cx.default_global::<Calls>()
                .stored
                .push((name.to_string(), value));
        }

        fn rebind_hotkeys(cx: &mut App) {
            cx.default_global::<Calls>().rebinds += 1;
        }

        fn host() -> Host {
            Host {
                settings,
                store,
                rebind_hotkeys,
                ..quiet_host()
            }
        }

        /// The settings page as far as the recorder sees it: its row, drawn while `shown`.
        struct Page {
            shown: bool,
        }

        impl Render for Page {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                if self.shown && is_listening(cx, OWNER) {
                    end_with_row(OWNER, window, cx);
                }
                div()
            }
        }

        /// A page whose row listens, drawn at least once since.
        fn listening(cx: &mut TestAppContext) -> (Entity<Page>, &mut VisualTestContext) {
            cx.update(|cx| cx.set_global(host()));
            let (page, window) = cx.add_window_view(|_, _| Page { shown: true });
            window.update(|window, _| window.activate_window());
            window.run_until_parked();
            assert!(window.update(|window, _| window.is_window_active()));
            window.update(|window, cx| listen_with(OWNER, SETTING, None, window, cx));
            window.run_until_parked();
            assert!(window.update(|_, cx| is_listening(cx, OWNER)));
            (page, window)
        }

        fn calls(cx: &mut VisualTestContext) -> (Vec<(String, Value)>, usize) {
            cx.update(|_, cx| {
                let calls = cx.default_global::<Calls>();
                (calls.stored.clone(), calls.rebinds)
            })
        }

        /// Listening ended without a change: the keys were registered again once and a
        /// combination pressed in `other`, another window of the app, is neither taken nor saved.
        fn ended_without_a_change(cx: &mut TestAppContext) {
            let other = cx.add_empty_window();
            assert!(!other.update(|_, cx| recording(cx)), "still listening");
            assert_eq!(calls(other), (Vec::new(), 1));
            other.simulate_keystrokes("cmd-shift-k");
            assert_eq!(calls(other), (Vec::new(), 1), "a later press was taken");
        }

        #[gpui::test]
        fn closing_the_window_ends_listening(cx: &mut TestAppContext) {
            let (_, window) = listening(cx);
            window.update(|window, _| window.remove_window());
            cx.run_until_parked();
            ended_without_a_change(cx);
        }

        #[gpui::test]
        fn the_window_no_longer_active_ends_listening(cx: &mut TestAppContext) {
            let (_, window) = listening(cx);
            window.deactivate_window();
            ended_without_a_change(cx);
        }

        #[gpui::test]
        fn a_frame_without_the_row_ends_listening(cx: &mut TestAppContext) {
            let (page, window) = listening(cx);
            window.update(|_, cx| {
                page.update(cx, |page, cx| {
                    page.shown = false;
                    cx.notify();
                })
            });
            window.run_until_parked();
            ended_without_a_change(cx);
        }

        #[gpui::test]
        fn releasing_the_page_ends_listening(cx: &mut TestAppContext) {
            let (_, window) = listening(cx);
            window.update(|window, cx| {
                window.replace_root(cx, |_, _| Page { shown: false });
            });
            window.run_until_parked();
            ended_without_a_change(cx);
        }

        #[gpui::test]
        fn a_press_while_the_row_stays_saves_the_combination(cx: &mut TestAppContext) {
            let (_, window) = listening(cx);
            window.simulate_keystrokes("cmd-shift-k");
            let (stored, rebinds) = calls(window);
            assert_eq!(stored.len(), 1, "one combination saved");
            assert_eq!(stored[0].0, SETTING);
            assert_eq!(
                Hotkey::parse(stored[0].1.as_str().unwrap()).unwrap(),
                Hotkey::parse("cmd+shift+k").unwrap()
            );
            assert_eq!(rebinds, 1, "registered again after the store");
            assert!(!window.update(|_, cx| recording(cx)));
            // The row drawn without listening drops its tie; that ends nothing more.
            window.run_until_parked();
            assert_eq!(calls(window).1, 1);
        }

        #[gpui::test]
        fn escape_ends_listening_and_the_row_going_later_does_nothing_more(
            cx: &mut TestAppContext,
        ) {
            let (_, window) = listening(cx);
            window.simulate_keystrokes("escape");
            assert_eq!(calls(window), (Vec::new(), 1));
            window.update(|window, _| window.remove_window());
            cx.run_until_parked();
            ended_without_a_change(cx);
        }
    }
}
