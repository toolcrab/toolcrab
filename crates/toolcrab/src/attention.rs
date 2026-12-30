//! Things that want the user's attention: the features' items
//! ([`toolcrab_ui::feature::FeatureUi::attention`], by
//! [`toolcrab_ui::feature::FeatureUi::attention_rank`]) and the app's own (a config file that could
//! not be read, a missing permission, agents' questions, the update, an error report), merged into
//! the model [`Attention`], and the button with a count that lists them in a menu (in the popover's
//! header row and the island's quick strip), in the look of their highest tone.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{Anchor, App, Context, SharedString, Subscription, Window, px};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::popover::Popover;
use gpui_component::{Sizable, v_flex};
use toolcrab_clipboard::ui::contract::AGENT_DELETE_ITEM;
use toolcrab_core::Caller;
use toolcrab_ui::clicks::TriggerOnFirstClick;
use toolcrab_ui::feature::UiRegistry;
use toolcrab_ui::scroll::{ChainScroll, POPOVER_PADDING, popover_room};
use toolcrab_ui::{QuickItem, QuickKind, QuickShape, i18n, t, tn, tokens};

use crate::agents::{once, permission};

pub const PERMISSIONS: &str = "permissions";
pub const SETTINGS: &str = "settings";
/// The places of the app's own sources among the features'
/// ([`toolcrab_ui::feature::FeatureUi::attention_rank`]).
const SETTINGS_RANK: u32 = 30;
const PERMISSIONS_RANK: u32 = 40;
const AGENTS_RANK: u32 = 50;
const UPDATE_RANK: u32 = 60;
const CRASH_RANK: u32 = 70;
/// The id of the island's quick-strip item.
pub const QUICK_ID: &str = "attention";
/// The popover's header row while there are items.
pub const ROW_HEIGHT: f32 = tokens::ICON_BUTTON;
/// The width of the button's list of rows: inside the narrowest panel with the list's padding.
const LIST_WIDTH: f32 = 280.0;

pub use toolcrab_ui::attention::{Action, Attention, Choice, Item, State, Target, Tone};

/// The button of a missing permission's item.
const OPEN_SETTINGS: Action = Action {
    label: toolcrab_ui::key!("settings.permissions.open_settings"),
    command: None,
};
/// How often the items are asked again for a change no source tells of (a permission given in
/// the system's settings, an update's state), so the closed island and the tray follow it.
const RECHECK: std::time::Duration = std::time::Duration::from_secs(2);

/// The Accessibility item: while it is not granted and a feature that needs it is on.
pub fn accessibility_items(granted: bool, needed: bool) -> Vec<Item> {
    if granted || !needed {
        return Vec::new();
    }
    vec![Item {
        source: PERMISSIONS,
        id: "accessibility.missing",
        count: None,
        file: None,
        agent: None,
        tone: Tone::Warning,
        text: t!("attention.accessibility.missing"),
        target: Target::RequestAccessibility,
        activity: None,
        action: Some(OPEN_SETTINGS),
        dismissible: false,
        version: None,
    }]
}

/// The items of the permissions besides Accessibility ([`accessibility_items`]): one for each that
/// a feature that is on needs and the system has not given ([`crate::permissions::Entry::warns`]).
/// Notifications may be off on purpose, so theirs can be dismissed.
pub fn permission_items(entries: &[crate::permissions::Entry]) -> Vec<Item> {
    use crate::permissions::Need;
    entries
        .iter()
        .filter(|entry| entry.warns())
        .filter_map(|entry| {
            let (id, text) = match entry.need {
                Need::Accessibility => return None,
                Need::Microphone => ("microphone.missing", t!("attention.microphone.missing")),
                Need::LaunchAtLogin => (
                    "launch_at_login.blocked",
                    t!("attention.launch_at_login.blocked"),
                ),
                Need::Notifications => (
                    "notifications.missing",
                    t!("attention.notifications.missing"),
                ),
            };
            Some(Item {
                source: PERMISSIONS,
                id,
                count: None,
                file: None,
                agent: None,
                tone: Tone::Warning,
                text,
                target: Target::RequestPermission(entry.need.id()),
                activity: None,
                action: Some(OPEN_SETTINGS),
                dismissible: entry.need == Need::Notifications,
                version: None,
            })
        })
        .collect()
}

/// The item for a config file that failed to load, naming its `copy`, until the user has looked at
/// the copy ([`Target::RevealConfigCopy`]); a later save does not clear it.
pub fn config_items(copy: Option<&std::path::Path>) -> Vec<Item> {
    copy_item(
        copy,
        "settings.config_broken",
        Tone::Error,
        Target::RevealConfigCopy,
        |file| t!("attention.settings.config_broken", file = file),
    )
}

/// The item while the last write of the config file `failed`: changes apply for this session only
/// until a write succeeds; its button writes again ([`Target::SaveSettings`]).
pub fn unsaved_items(failed: bool) -> Vec<Item> {
    if !failed {
        return Vec::new();
    }
    vec![Item {
        source: SETTINGS,
        id: "settings.not_saved",
        count: None,
        file: None,
        agent: None,
        tone: Tone::Error,
        text: t!("attention.settings.not_saved"),
        target: Target::SaveSettings,
        activity: None,
        action: Some(Action {
            label: toolcrab_ui::key!("attention.action.try_again"),
            command: None,
        }),
        dismissible: false,
        version: None,
    }]
}

/// The item while saving is `held` since the start: the config file is not saved over until the
/// user says so (Start fresh, Copy and save: [`Target::SaveSettings`]) or fixes it and restarts.
/// Once saying so found that no copy of the file at `not_copied` could be made, it says that.
pub fn held_items(
    held: Option<crate::settings::Held>,
    not_copied: Option<&std::path::Path>,
) -> Vec<Item> {
    use crate::settings::Held;
    let Some(held) = held else {
        return Vec::new();
    };
    let (id, text, label) = match held {
        Held::Unreadable => (
            "settings.config_unreadable",
            t!("attention.settings.config_unreadable"),
            toolcrab_ui::key!("attention.action.start_fresh"),
        ),
        Held::Unfit => (
            "settings.config_unfit",
            t!("attention.settings.config_unfit"),
            toolcrab_ui::key!("attention.action.copy_and_save"),
        ),
    };
    let folder = not_copied.map(|file| file.parent().unwrap_or(file).display().to_string());
    let (id, text) = match &folder {
        Some(folder) => (
            "settings.config_not_copied",
            t!("attention.settings.config_not_copied", file = folder),
        ),
        None => (id, text),
    };
    vec![Item {
        source: SETTINGS,
        id,
        count: None,
        file: folder,
        agent: None,
        tone: Tone::Error,
        text,
        target: Target::SaveSettings,
        activity: None,
        action: Some(Action {
            label,
            command: None,
        }),
        dismissible: false,
        version: None,
    }]
}

/// The item for a config file a migration changed at start, naming the `copy` kept of the old one,
/// until the user has looked at it ([`Target::RevealMigratedCopy`]).
pub fn migrated_items(copy: Option<&std::path::Path>) -> Vec<Item> {
    copy_item(
        copy,
        "settings.config_migrated",
        Tone::Warning,
        Target::RevealMigratedCopy,
        |file| t!("attention.settings.config_migrated", file = file),
    )
}

fn copy_item(
    copy: Option<&std::path::Path>,
    id: &'static str,
    tone: Tone,
    target: Target,
    text: impl FnOnce(&str) -> String,
) -> Vec<Item> {
    let Some(copy) = copy else {
        return Vec::new();
    };
    let file = copy.file_name().map_or_else(
        || copy.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    );
    vec![Item {
        source: SETTINGS,
        id,
        count: None,
        tone,
        text: text(&file),
        file: Some(file),
        agent: None,
        target,
        activity: None,
        action: None,
        dismissible: false,
        version: None,
    }]
}

/// The item while calls wait for "Allow once" ([`once::waiting`]), opening the Agents page: the
/// calls of one known agent name it ("Codex asks to allow 1 call"), any others are counted.
pub fn once_items(waiting: &[once::Request]) -> Vec<Item> {
    let Some(first) = waiting.first() else {
        return Vec::new();
    };
    let count = waiting.len() as u64;
    let agent = (permission::known(Some(first.agent)).is_some()
        && waiting.iter().all(|request| request.agent == first.agent))
    .then(|| first.agent.to_string());
    let text = match &agent {
        Some(key) => tn!(
            "attention.agents.once.agent",
            count,
            agent = permission::name(key)
        ),
        None => tn!("attention.agents.once", count),
    };
    vec![Item {
        source: permission::SOURCE,
        id: "agents.once",
        count: Some(count),
        file: None,
        agent,
        tone: Tone::Warning,
        text,
        target: Target::SettingsPage(crate::settings_window::SettingsPage::AGENTS.0),
        activity: None,
        action: None,
        dismissible: false,
        version: None,
    }]
}

/// Every item now: each source in rank order, the features' and the app's.
pub fn current(cx: &App) -> Attention {
    let uis = cx.global::<UiRegistry>();
    let mut sources: Vec<(u32, &'static str, Vec<Item>)> = uis
        .iter()
        .map(|ui| (ui.attention_rank(), ui.id(), ui.attention(cx)))
        .collect();
    let held = crate::settings::held(cx);
    let not_copied = crate::settings::not_copied(cx);
    let mut settings = held_items(held, not_copied.as_deref());
    settings.extend(unsaved_items(crate::settings::write_failed(cx)));
    if held.is_none() {
        settings.extend(config_items(crate::settings::broken_copy(cx).as_deref()));
    }
    settings.extend(migrated_items(
        crate::settings::migrated_copy(cx).as_deref(),
    ));
    sources.push((SETTINGS_RANK, SETTINGS, settings));
    let permissions = crate::permissions::entries(cx);
    let mut permission_warnings = accessibility_items(
        toolcrab_platform::accessibility_granted(),
        crate::permissions::needs_accessibility(cx),
    );
    permission_warnings.extend(permission_items(&permissions));
    sources.push((PERMISSIONS_RANK, PERMISSIONS, permission_warnings));
    let mut agents = permission::attention_items(&permission::waiting(cx));
    agents.extend(once_items(&once::waiting(cx)));
    sources.push((AGENTS_RANK, permission::SOURCE, agents));
    sources.push((
        UPDATE_RANK,
        crate::update::view::SOURCE,
        crate::update::attention_items(cx),
    ));
    sources.push((
        CRASH_RANK,
        crate::crash::view::SOURCE,
        crate::crash::attention_items(),
    ));
    sources.sort_by_key(|(rank, _, _)| *rank);
    let mut attention = Attention::default();
    for (_, source, items) in sources {
        attention.set(source, items);
    }
    attention
}

/// The items of `attention` that `dismissed` (what each Dismiss hid, [`Item::state`]) does not
/// hide, in their order: an item not dismissible always shows, a dismissed one again once its count
/// or version changed.
pub fn visible(attention: &Attention, dismissed: &[State]) -> Attention {
    let mut shown = attention.clone();
    shown.retain(|item| !(item.dismissible && dismissed.contains(&item.state())));
    shown
}

/// Whether the dismissal `dismissed` still holds among `all` the items: until an item with its
/// key says something else; while none has its key (a check runs, it failed once) it waits.
fn still_dismissed(dismissed: &State, all: &Attention) -> bool {
    all.items()
        .iter()
        .filter(|item| item.key() == dismissed.key)
        .all(|item| item.state() == *dismissed)
}

/// Whether the island's quick strip gains or loses its attention button between `before` and
/// `now`.
fn button_comes_or_goes(before: &Attention, now: &Attention) -> bool {
    (before.count() == 0) != (now.count() == 0)
}

/// The app's attention layer: what was dismissed (in memory: back after a restart) and the
/// visible items last told to the island and the tray.
#[derive(Default)]
struct Layer {
    dismissed: Vec<State>,
    told: Attention,
}

impl gpui::Global for Layer {}

/// The items every surface shows now: [`current`] less the dismissed ones ([`visible`]).
pub fn shown(cx: &App) -> Attention {
    let all = current(cx);
    match cx.try_global::<Layer>() {
        Some(layer) => visible(&all, &layer.dismissed),
        None => all,
    }
}

/// Takes a fresh look at the items: when the visible ones changed, the island asks again (its quick
/// strip too when its button comes or goes) and the tray follows. A dismissal whose item changed is
/// forgotten ([`still_dismissed`]).
///
/// Decision record: `docs/adr/0056-deferred-window-updates.md`.
pub fn refresh(cx: &mut App) {
    let all = current(cx);
    let layer = cx.default_global::<Layer>();
    layer.dismissed.retain(|d| still_dismissed(d, &all));
    let now = visible(&all, &layer.dismissed);
    if now == layer.told {
        return;
    }
    let reload = button_comes_or_goes(&layer.told, &now);
    layer.told = now;
    cx.defer(move |cx| {
        if let Some(island) = crate::island::window(cx) {
            if reload {
                island.reload_quick(cx);
            }
            island.redraw(cx);
        }
    });
    crate::tray::update_mark(cx);
}

/// The visible items last told ([`refresh`]).
pub fn told(cx: &App) -> Attention {
    cx.try_global::<Layer>()
        .map(|layer| layer.told.clone())
        .unwrap_or_default()
}

/// The highest tone of the visible items last told ([`refresh`]).
pub fn told_tone(cx: &App) -> Option<Tone> {
    cx.try_global::<Layer>()
        .and_then(|layer| layer.told.highest())
}

/// Follows the items: at once, on every feature's change, and every [`RECHECK`] for the sources
/// that tell of none, such as a permission granted in the system's settings. At the same times the
/// pill follows Read aloud's readiness, every window redrawn when it changed
/// ([`crate::pill::follow`]), and at each [`RECHECK`] a pill that could not start tries again
/// ([`crate::pill::retry`]).
pub fn watch(cx: &mut App) {
    let uis = cx.global::<UiRegistry>().clone();
    let follow: Vec<Subscription> = uis
        .iter()
        .filter_map(|ui| ui.observe_attention(Rc::new(changed), cx))
        .collect();
    cx.spawn(async move |cx| {
        let _follow = follow;
        loop {
            cx.background_executor().timer(RECHECK).await;
            cx.update(|cx| {
                crate::pill::retry(cx);
                changed(cx);
            });
        }
    })
    .detach();
    refresh(cx);
}

/// A feature's change: the pill's wants and the windows when Read aloud's readiness changed,
/// then the items.
fn changed(cx: &mut App) {
    if crate::pill::follow(cx) {
        cx.refresh_windows();
    }
    refresh(cx);
}

/// Does what a click in an item's row asks for, as the user's own click.
pub fn choose(item: Item, choice: Choice, cx: &mut App) {
    match choice {
        Choice::Act => match item.action().command {
            Some(name) => run_command(name, cx),
            None => run(item.target, cx),
        },
        Choice::Dismiss if item.source == crate::crash::view::SOURCE => {
            crate::crash::see();
        }
        Choice::Dismiss => cx.default_global::<Layer>().dismissed.push(item.state()),
    }
    refresh(cx);
    cx.refresh_windows();
}

/// Runs command `name` of an item's action: the update's commands go to the update, the others
/// to their feature.
fn run_command(name: &'static str, cx: &mut App) {
    let command = toolcrab_core::Command::new(name, serde_json::json!({}));
    if crate::update::handles(name) {
        if let Err(error) = crate::update::run(&command, cx) {
            log::warn!("{name}: {}", error.message);
        }
    } else {
        crate::features::dispatch(command, cx);
    }
}

/// Starts what pasting needs ([`toolcrab_platform::prepare_paste`]) and redraws every window when
/// the permission changes off a redraw (a grant at the portal), so the item and the settings row
/// follow.
pub fn watch_permission(cx: &mut App) {
    use futures::StreamExt;
    toolcrab_ui::paste::report_closed_windows(cx);
    let (sender, mut changes) = futures::channel::mpsc::unbounded::<()>();
    toolcrab_platform::prepare_paste(
        crate::APP_ID,
        Box::new(move || {
            let _ = sender.unbounded_send(());
        }),
    );
    cx.spawn(async move |cx| {
        while changes.next().await.is_some() {
            cx.update(|cx| cx.refresh_windows());
        }
    })
    .detach();
}

/// Redraws the view of `cx` whenever a feature's attention items may have changed.
pub fn observe<V: 'static>(cx: &mut Context<V>) -> Vec<Subscription> {
    let uis = cx.global::<UiRegistry>().clone();
    let view = cx.weak_entity();
    uis.iter()
        .filter_map(|ui| {
            let view = view.clone();
            ui.observe_attention(
                Rc::new(move |cx| {
                    let _ = view.update(cx, |_, cx| cx.notify());
                }),
                cx,
            )
        })
        .collect()
}

/// The text of `item` in `locale`. An item that counts one agent's things reads the plural
/// `attention.<id>.agent`.
pub fn text_in(item: &Item, locale: &str) -> String {
    let key = match (item.count, &item.agent) {
        (Some(_), Some(_)) => format!("attention.{}.agent", item.id),
        _ => format!("attention.{}", item.id),
    };
    let file = item.file.as_deref().unwrap_or_default();
    let agent = item
        .agent
        .as_deref()
        .map(|key| permission::name_in(key, locale))
        .unwrap_or_default();
    let args: &[(&str, &dyn std::fmt::Display)] = &[("file", &file), ("agent", &agent)];
    match item.count {
        Some(count) => i18n::plural_in(locale, &key, count, args),
        None => i18n::text_in(locale, &key, args),
    }
}

/// `attention.list`: every item with its id, source, severity (its tone: `info`, `warning`,
/// `error`), count, English text, its row's action (English label, command or null) and
/// whether the user may dismiss it, in the indicator's order; dismissed ones too.
pub fn listing(attention: &Attention) -> serde_json::Value {
    let items: Vec<serde_json::Value> = attention
        .items()
        .iter()
        .map(|item| {
            serde_json::json!({
                "id": item.id,
                "source": item.source,
                "severity": match item.tone {
                    Tone::Info => "info",
                    Tone::Warning => "warning",
                    Tone::Error => "error",
                },
                "count": item.count,
                "text": text_in(item, i18n::SOURCE),
                "action": {
                    "label": i18n::text_in(i18n::SOURCE, item.action().label, &[]),
                    "command": item.action().command,
                },
                "dismissible": item.dismissible,
            })
        })
        .collect();
    serde_json::json!({ "count": items.len(), "items": items })
}

/// `attention.list` for `caller`: an agent is not shown the undo of an agent's clipboard
/// deletes, which the delete's own answer keeps from it.
pub fn listing_for(attention: &Attention, caller: Caller) -> serde_json::Value {
    let mut shown = attention.clone();
    if caller == Caller::Mcp
        && let Some(held) = attention
            .items()
            .iter()
            .find(|item| item.id == AGENT_DELETE_ITEM)
    {
        let rest = attention
            .items()
            .iter()
            .filter(|item| item.source == held.source && item.id != AGENT_DELETE_ITEM)
            .cloned()
            .collect();
        shown.set(held.source, rest);
    }
    listing(&shown)
}

/// The popover's extra height for `count` items: its header row, or nothing.
pub fn header_height(count: usize) -> f32 {
    if count == 0 {
        0.0
    } else {
        ROW_HEIGHT + tokens::GAP
    }
}

/// A reveal of a file, with what runs if the file manager says only later that it showed it.
type Reveal = fn(&Path, Box<dyn FnOnce() + Send>) -> anyhow::Result<bool>;

/// Shows the kept config copy that `copy` gives in the file manager with `reveal`, and lets its
/// item go (`forget`) once it was shown, also when the file manager says so only later.
fn reveal_copy(
    copy: fn(&App) -> Option<PathBuf>,
    forget: fn(&mut App),
    reveal: Reveal,
    cx: &mut App,
) {
    let Some(path) = copy(cx) else {
        forget(cx);
        return;
    };
    let (send, shown_late) = futures::channel::oneshot::channel();
    let shown = reveal(
        &path,
        Box::new(move || {
            let _ = send.send(());
        }),
    );
    if let Err(error) = &shown {
        log::warn!("cannot show {}: {error:#}", path.display());
    }
    if copy_seen(&shown) {
        forget(cx);
    } else if matches!(shown, Ok(false)) {
        cx.spawn(async move |cx| {
            if shown_late.await.is_ok() {
                cx.update(|cx| {
                    if copy(cx).as_ref() == Some(&path) {
                        forget(cx);
                        cx.refresh_windows();
                    }
                });
            }
        })
        .detach();
    }
}

fn reveal_in_file_manager(
    path: &Path,
    shown_late: Box<dyn FnOnce() + Send>,
) -> anyhow::Result<bool> {
    toolcrab_platform::reveal_in_file_manager_answered(path, shown_late)
}

/// Whether a reveal's `result` lets the copy's item go: the copy counts as shown, or this OS shows
/// no files and the item's text, which names the file, is all the user gets. A failed reveal, or
/// one not known to have shown the copy yet, keeps it for another try.
fn copy_seen(result: &anyhow::Result<bool>) -> bool {
    match result {
        Ok(shown) => *shown,
        Err(error) => toolcrab_platform::is_unsupported(error),
    }
}

/// Runs what an item leads to.
pub fn run(target: Target, cx: &mut App) {
    match target {
        Target::Tool(id) => crate::main_window::show_tool(id, cx),
        Target::RequestAccessibility => crate::permissions::Need::Accessibility.request(cx),
        Target::RequestPermission(id) => {
            if let Some(need) = crate::permissions::Need::from_id(id) {
                need.request(cx);
            }
        }
        Target::RevealConfigCopy => reveal_copy(
            crate::settings::broken_copy,
            crate::settings::forget_broken_copy,
            reveal_in_file_manager,
            cx,
        ),
        Target::RevealMigratedCopy => reveal_copy(
            crate::settings::migrated_copy,
            crate::settings::forget_migrated_copy,
            reveal_in_file_manager,
            cx,
        ),
        Target::SaveSettings => {
            crate::settings::save_again(cx);
            toolcrab_clipboard::ui::contract::apply_recording(cx);
        }
        Target::SettingsPage(page) => {
            // Non-short-circuit `|`: both are seen. The redraw takes their items off the island.
            if page == crate::update::view::PAGE
                && (crate::update::see_notice(cx) | crate::crash::see())
            {
                cx.refresh_windows();
            }
            crate::main_window::show_settings(crate::settings_window::SettingsPage(page), cx);
        }
    }
}

fn tooltip(count: usize) -> String {
    tn!("attention.button.tooltip", count as u64)
}

/// Closes the panel the button sits in after a choice.
pub type Done = Rc<dyn Fn(&mut Window, &mut App)>;

/// The icon of the highest tone with the count in its colour, `height` points tall and `width` wide
/// (`None`: as needed), nothing without items; a click lists the items as rows
/// ([`toolcrab_ui::attention::row`]), redrawn while open so a dismissed one leaves; an action, or
/// dismissing the last row, closes the list (`done` runs after an action). Rows that do not fit in
/// the window scroll.
///
/// Decision record: `docs/adr/0056-deferred-window-updates.md`.
pub fn button(
    id: &'static str,
    attention: &Attention,
    (height, width): (f32, Option<f32>),
    done: Done,
    cx: &App,
) -> Option<impl IntoElement + use<>> {
    let tone = attention.highest()?;
    let count = attention.count();
    let trigger = Button::new(id)
        .icon(toolcrab_ui::attention::icon(tone))
        .label(i18n::count(count as u64))
        .ghost()
        .xsmall()
        .h(px(height))
        .when_some(width, |button, width| button.w(px(width)))
        .text_color(toolcrab_ui::attention::colour(tone, cx))
        .tab_stop(true)
        .tooltip(toolcrab_ui::tooltip::text(tooltip(count)));
    let list = Popover::new(SharedString::from(format!("{id}-list")))
        .anchor(Anchor::TopRight)
        .trigger_on_first_click(trigger)
        .content(move |_, window, cx| {
            let list = cx.entity();
            let attention = shown(cx);
            let last = attention.count() == 1;
            let rows = attention.items().iter().enumerate().map(|(index, item)| {
                let (list, done, item_clicked) = (list.clone(), done.clone(), item.clone());
                let on: toolcrab_ui::attention::OnChoice = Rc::new(move |choice, window, cx| {
                    let item = item_clicked.clone();
                    cx.defer(move |cx| choose(item, choice, cx));
                    match choice {
                        Choice::Act => {
                            list.update(cx, |list, cx| list.dismiss(window, cx));
                            done(window, cx);
                        }
                        Choice::Dismiss if last => {
                            list.update(cx, |list, cx| list.dismiss(window, cx));
                        }
                        Choice::Dismiss => list.update(cx, |_, cx| cx.notify()),
                    }
                });
                toolcrab_ui::attention::row(id, index, item, on, cx)
            });
            v_flex()
                .id("rows")
                .debug_selector(move || format!("{id}-rows"))
                .w(px(LIST_WIDTH + POPOVER_PADDING))
                .mr(px(-POPOVER_PADDING))
                .pr(px(POPOVER_PADDING))
                .max_h(px(popover_room(window)))
                .gap(px(tokens::ROW_GAP))
                .children(rows)
                .overflow_y_chained()
                .scrollbar()
        });
    Some(list)
}

/// The island's quick item: the same button, redrawn with the items of the moment.
pub fn quick_item(cx: &mut App) -> QuickItem {
    QuickItem {
        id: QUICK_ID,
        title_key: toolcrab_ui::key!("attention.quick.title"),
        view: cx.new(|_| QuickButton).into(),
        shape: quick_shape(),
    }
}

/// The quick item's shape: a group of its own, an icon and a short count.
pub fn quick_shape() -> QuickShape {
    QuickShape {
        kind: QuickKind::Group,
        width: 2.0 * tokens::QUICK_TOGGLE_WIDTH,
    }
}

struct QuickButton;

impl Render for QuickButton {
    /// Decision record: `docs/adr/0056-deferred-window-updates.md`.
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let attention = told(cx);
        let done: Done = Rc::new(|_, cx| cx.defer(crate::island::collapse));
        match button(
            "island-attention",
            &attention,
            (tokens::QUICK_ITEM_HEIGHT, Some(quick_shape().width)),
            done,
            cx,
        ) {
            Some(button) => button.into_any_element(),
            None => gpui::Empty.into_any_element(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings_window::agents_page::tests::click;
    use toolcrab_clipboard::ui::contract::clipboard_items;
    use toolcrab_homebrew::ui::contract::homebrew_items;
    use toolcrab_ui::scroll::POPOVER_MARGIN;

    #[test]
    fn a_config_copy_item_goes_only_once_the_copy_was_shown() {
        assert!(copy_seen(&Ok(true)), "shown");
        assert!(
            !copy_seen(&Ok(false)),
            "the file manager has not answered yet: it may still fail"
        );
        assert!(
            !copy_seen(&Err(anyhow::anyhow!("Explorer failed"))),
            "a failed reveal keeps the item"
        );
        let unsupported: anyhow::Error = toolcrab_platform::Unsupported("revealing files").into();
        assert!(
            copy_seen(&Err(unsupported.context("cannot show"))),
            "an OS that shows no files: the text is all there is"
        );
    }

    /// The kept copy the test reveals.
    struct Kept(Option<PathBuf>);

    impl gpui::Global for Kept {}

    thread_local! {
        /// What the next reveal answers in time.
        static ANSWER: std::cell::RefCell<Option<anyhow::Result<bool>>> =
            const { std::cell::RefCell::new(None) };
        /// What the last reveal runs if the file manager says later that it showed the copy.
        static LATE: std::cell::RefCell<Option<Box<dyn FnOnce() + Send>>> =
            const { std::cell::RefCell::new(None) };
    }

    #[gpui::test]
    fn a_config_copy_item_goes_once_the_file_manager_says_it_showed_it(
        cx: &mut gpui::TestAppContext,
    ) {
        let reveal: Reveal = |_, shown_late| {
            LATE.with(|late| *late.borrow_mut() = Some(shown_late));
            ANSWER.with(|answer| answer.borrow_mut().take().unwrap())
        };
        let copy = |cx: &App| cx.global::<Kept>().0.clone();
        let forget = |cx: &mut App| cx.global_mut::<Kept>().0 = None;
        let keep = |path: &str, cx: &mut gpui::TestAppContext| {
            cx.update(|cx| cx.set_global(Kept(Some(PathBuf::from(path)))))
        };
        let click = |answer: anyhow::Result<bool>, cx: &mut gpui::TestAppContext| {
            ANSWER.with(|slot| *slot.borrow_mut() = Some(answer));
            cx.update(|cx| reveal_copy(copy, forget, reveal, cx));
            cx.run_until_parked();
        };
        let kept = |cx: &mut gpui::TestAppContext| cx.update(|cx| copy(cx));
        let late = || LATE.with(|late| late.borrow_mut().take().unwrap());

        cx.update(|cx| cx.set_global(Kept(None)));
        click(Ok(true), cx);
        assert_eq!(kept(cx), None, "no copy left: nothing to keep");

        keep("/c/config.toml.broken", cx);
        click(Ok(true), cx);
        assert_eq!(kept(cx), None, "shown at once");

        keep("/c/config.toml.broken", cx);
        click(Err(anyhow::anyhow!("no file manager")), cx);
        drop(late());
        cx.run_until_parked();
        assert!(kept(cx).is_some(), "refused at once: kept for another try");

        click(Ok(false), cx);
        assert!(kept(cx).is_some(), "still waiting");
        late()();
        cx.run_until_parked();
        assert_eq!(kept(cx), None, "shown late");

        keep("/c/config.toml.broken", cx);
        click(Ok(false), cx);
        drop(late());
        cx.run_until_parked();
        assert!(kept(cx).is_some(), "refused late: kept for another try");

        click(Ok(false), cx);
        let shown_late = late();
        keep("/c/config.toml.broken.1", cx);
        shown_late();
        cx.run_until_parked();
        assert_eq!(
            kept(cx),
            Some(PathBuf::from("/c/config.toml.broken.1")),
            "a newer copy kept meanwhile stays"
        );
    }

    const HOMEBREW: &str = toolcrab_homebrew::ID;
    const CLIPBOARD: &str = "clipboard";

    #[test]
    fn the_listing_is_empty_without_items_and_counts_in_english() {
        assert_eq!(
            listing(&Attention::default()),
            serde_json::json!({ "count": 0, "items": [] })
        );
        let mut attention = Attention::default();
        attention.set(HOMEBREW, homebrew_items(Some(0), false, true));
        attention.set(CLIPBOARD, clipboard_items(0, true));
        assert_eq!(
            listing(&attention)["count"],
            0,
            "zero updates and copies give no item"
        );

        attention.set(HOMEBREW, homebrew_items(Some(1), false, true));
        let one = listing(&attention);
        assert_eq!(
            one["items"],
            serde_json::json!([{
                "id": "homebrew.updates",
                "source": "homebrew",
                "severity": "info",
                "count": 1,
                "text": "1 Homebrew update",
                "action": { "label": "Open Homebrew", "command": null },
                "dismissible": true,
            }])
        );

        attention.set(HOMEBREW, homebrew_items(Some(12), false, true));
        attention.set(CLIPBOARD, clipboard_items(3, true));
        attention.set(PERMISSIONS, accessibility_items(false, true));
        let several = listing(&attention);
        assert_eq!(several["count"], 3);
        let ids: Vec<&str> = several["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["id"].as_str().unwrap())
            .collect();
        assert_eq!(
            ids,
            [
                "homebrew.updates",
                "clipboard.likely_passwords",
                "accessibility.missing"
            ]
        );
        assert_eq!(several["items"][0]["text"], "12 Homebrew updates");
        assert_eq!(several["items"][1]["count"], 3);
        assert_eq!(several["items"][2]["count"], serde_json::Value::Null);

        attention.set(HOMEBREW, homebrew_items(Some(12), true, true));
        let failed = &listing(&attention)["items"][0];
        assert_eq!(
            (failed["id"].as_str(), failed["severity"].as_str()),
            (Some("homebrew.check_failed"), Some("error"))
        );
    }

    #[test]
    fn the_listing_stays_english_whatever_language_the_items_were_made_in() {
        let items = homebrew_items(Some(5), false, true);
        let german = text_in(&items[0], "de");
        assert_ne!(german, text_in(&items[0], "en"));
        assert_eq!(
            text_in(&items[0], "en"),
            items[0].text,
            "the UI text is the same item"
        );
        let item = Item {
            text: german,
            ..items[0].clone()
        };
        let mut attention = Attention::default();
        attention.set(HOMEBREW, vec![item]);
        assert_eq!(
            listing(&attention)["items"][0]["text"],
            "5 Homebrew updates"
        );
        for (id, count) in [
            ("clipboard.likely_passwords", Some(21)),
            ("accessibility.missing", None),
            ("homebrew.check_failed", None),
        ] {
            let item = Item {
                id,
                count,
                ..items[0].clone()
            };
            for language in toolcrab_ui::i18n::LANGUAGES {
                let text = text_in(&item, language.code);
                assert!(
                    !text.is_empty() && !text.starts_with("attention."),
                    "{id} {text}"
                );
            }
        }
    }

    fn item(source: &'static str, text: &str, tone: Tone) -> Item {
        Item {
            source,
            id: "test",
            count: None,
            file: None,
            agent: None,
            tone,
            text: text.into(),
            target: Target::Tool(source),
            activity: None,
            action: None,
            dismissible: false,
            version: None,
        }
    }

    /// A feature with these items.
    struct Gives(Vec<Item>);

    impl toolcrab_ui::feature::FeatureUi for Gives {
        fn id(&self) -> &'static str {
            HOMEBREW
        }

        fn attention(&self, _: &App) -> Vec<Item> {
            self.0.clone()
        }
    }

    struct Header;

    impl Render for Header {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let done: Done = Rc::new(|_, _| {});
            let list = button("header", &shown(cx), (ROW_HEIGHT, None), done, cx);
            gpui::div().flex().items_start().justify_end().child(
                gpui::div()
                    .debug_selector(|| "header".into())
                    .children(list),
            )
        }
    }

    #[gpui::test]
    fn a_double_click_on_the_count_leaves_its_list_open(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::settings::store_for_test(cx, toolcrab_core::Settings::default());
            let items = vec![item(HOMEBREW, "one", Tone::Info)];
            cx.set_global(UiRegistry(vec![Rc::new(Gives(items))]));
        });
        let (_, window) = cx.add_window_view(|_, _| Header);
        window.run_until_parked();
        let at = window.debug_bounds("header").unwrap().center();
        for (row, open) in [(1, true), (2, false), (3, true)] {
            for click_count in [1, 2] {
                click(window, at, click_count);
                assert_eq!(
                    window.debug_bounds("header-row-0").is_some(),
                    open,
                    "row {row}, click {click_count}"
                );
            }
        }
    }

    #[gpui::test]
    fn long_failures_scroll_inside_the_smallest_popover_and_a_short_one_needs_no_scroll(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::settings::store_for_test(cx, toolcrab_core::Settings::default());
        });
        let long = t!(
            "attention.clipboard.history_reset",
            file = "/Users/me/Library/Application Support/toolcrab/history.broken"
        );
        let height = tokens::MIN_PANEL_HEIGHT;
        for (text, count, scrolls) in [("Disk full", 1, false), (&long, 3, true)] {
            let items: Vec<Item> = ["1", "2", "3"][..count]
                .iter()
                .map(|id| Item {
                    id,
                    ..item(HOMEBREW, text, Tone::Error)
                })
                .collect();
            cx.update(|cx| cx.set_global(UiRegistry(vec![Rc::new(Gives(items.clone()))])));
            let (_, window) = cx.add_window_view(|_, _| Header);
            window.simulate_resize(gpui::size(px(tokens::PANEL_WIDTH), px(height)));
            window.run_until_parked();
            let at = window.debug_bounds("header").unwrap().center();
            click(window, at, 1);

            let rows = ["header-row-0", "header-row-1", "header-row-2"];
            let last = rows[items.len() - 1];
            let measured = window.update(|_, cx| {
                let heights = items
                    .iter()
                    .map(|item| toolcrab_ui::attention::row_height(item, LIST_WIDTH, cx));
                heights.sum::<f32>() + (items.len() - 1) as f32 * tokens::ROW_GAP
            });
            let area = window.debug_bounds("header-rows").unwrap();
            let first = window.debug_bounds(rows[0]).unwrap();
            let end = window.debug_bounds(last).unwrap();
            assert_eq!(f32::from(first.size.width), LIST_WIDTH);
            assert_eq!(f32::from(end.bottom() - first.top()), measured);
            let around = POPOVER_MARGIN + POPOVER_PADDING;
            assert!(area.top() >= px(around), "{area:?}");
            let lowest = px(height - around);
            assert!(area.bottom() <= lowest, "{area:?}");
            assert_eq!(end.bottom() > area.bottom(), scrolls, "{end:?} {area:?}");
            if !scrolls {
                assert_eq!(f32::from(area.size.height), measured);
            }

            window.simulate_event(gpui::ScrollEvent {
                position: area.center(),
                delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(-5_000.0))),
                ..Default::default()
            });
            window.run_until_parked();
            let end = window.debug_bounds(last).unwrap();
            assert_eq!(end.bottom(), area.bottom(), "the end can be reached");
        }
    }

    fn texts(attention: &Attention) -> Vec<&str> {
        attention.items().iter().map(|i| i.text.as_str()).collect()
    }

    #[test]
    fn sources_merge_in_the_order_they_first_gave_items() {
        let mut attention = Attention::default();
        assert_eq!((attention.count(), attention.highest()), (0, None));
        attention.set("a", vec![item("a", "a1", Tone::Warning)]);
        attention.set(
            "b",
            vec![
                item("b", "b1", Tone::Warning),
                item("b", "b2", Tone::Warning),
            ],
        );
        assert_eq!(texts(&attention), ["a1", "b1", "b2"]);
        assert_eq!(attention.count(), 3);
    }

    #[test]
    fn a_source_replaces_its_items_in_place() {
        let mut attention = Attention::default();
        attention.set("a", vec![item("a", "a1", Tone::Warning)]);
        attention.set("b", vec![item("b", "b1", Tone::Warning)]);
        attention.set("c", vec![item("c", "c1", Tone::Warning)]);
        attention.set(
            "b",
            vec![item("b", "b2", Tone::Error), item("b", "b3", Tone::Warning)],
        );
        assert_eq!(
            texts(&attention),
            ["a1", "b2", "b3", "c1"],
            "b keeps its place"
        );
        attention.set("a", vec![item("a", "a2", Tone::Warning)]);
        assert_eq!(
            texts(&attention),
            ["a2", "b2", "b3", "c1"],
            "the first place"
        );
        attention.set("c", vec![item("c", "c2", Tone::Warning)]);
        assert_eq!(
            texts(&attention),
            ["a2", "b2", "b3", "c2"],
            "the last place"
        );
    }

    #[test]
    fn a_source_with_nothing_left_disappears_and_others_stay() {
        let mut attention = Attention::default();
        attention.set("a", vec![item("a", "a1", Tone::Error)]);
        attention.set("b", vec![item("b", "b1", Tone::Warning)]);
        assert_eq!(attention.highest(), Some(Tone::Error));
        attention.set("a", Vec::new());
        assert_eq!(texts(&attention), ["b1"]);
        assert_eq!(
            attention.highest(),
            Some(Tone::Warning),
            "the error went with it"
        );
        attention.set("never", Vec::new());
        attention.set("b", Vec::new());
        assert_eq!(attention, Attention::default());
    }

    #[test]
    fn a_source_cannot_set_the_items_of_another() {
        let mut attention = Attention::default();
        attention.set("b", vec![item("b", "b1", Tone::Warning)]);
        attention.set("a", vec![item("b", "forged", Tone::Error)]);
        assert_eq!(texts(&attention), ["b1"]);
    }

    #[test]
    fn homebrew_counts_updates_only_when_allowed_and_a_failure_wins() {
        let texts =
            |items: Vec<Item>| -> Vec<String> { items.into_iter().map(|i| i.text).collect() };
        assert!(homebrew_items(None, true, true).is_empty(), "feature off");
        assert!(homebrew_items(Some(0), false, true).is_empty());
        assert_eq!(
            texts(homebrew_items(Some(1), false, true)),
            ["1 Homebrew update"]
        );
        assert_eq!(
            texts(homebrew_items(Some(12), false, true)),
            ["12 Homebrew updates"]
        );
        assert!(
            homebrew_items(Some(12), false, false).is_empty(),
            "setting off"
        );
        let failed = homebrew_items(Some(3), true, false);
        assert_eq!(failed.len(), 1, "the error shows even with updates hidden");
        assert_eq!(failed[0].tone, Tone::Error);
        assert_eq!(failed[0].target, Target::Tool(HOMEBREW));
        assert_eq!(homebrew_items(Some(2), false, true)[0].tone, Tone::Info);
        assert_eq!(failed[0].text, "The Homebrew check failed");
    }

    #[test]
    fn the_homebrew_count_takes_its_plural_form() {
        let text = |count| homebrew_items(Some(count), false, true)[0].text.clone();
        assert_eq!(text(1), "1 Homebrew update");
        assert_eq!(text(2), "2 Homebrew updates");
        assert_eq!(text(5), "5 Homebrew updates");
        assert_eq!(text(21), "21 Homebrew updates");
    }

    #[test]
    fn the_tooltip_counts_the_items() {
        assert_eq!(tooltip(0), "0 things need your attention");
        assert_eq!(tooltip(1), "1 thing needs your attention");
        assert_eq!(tooltip(2), "2 things need your attention");
        assert_eq!(tooltip(5), "5 things need your attention");
        assert_eq!(tooltip(21), "21 things need your attention");
    }

    #[test]
    fn accessibility_is_asked_for_only_when_missing_and_needed() {
        assert!(accessibility_items(true, true).is_empty());
        assert!(accessibility_items(true, false).is_empty());
        assert!(
            accessibility_items(false, false).is_empty(),
            "nothing needs it"
        );
        let items = accessibility_items(false, true);
        assert_eq!(items.len(), 1);
        assert_eq!(
            (items[0].tone, items[0].target),
            (Tone::Warning, Target::RequestAccessibility)
        );
        assert_eq!(items[0].text, "Accessibility permission is missing");
    }

    #[test]
    fn the_microphone_and_start_at_login_are_asked_for_only_when_missing_and_needed() {
        use crate::permissions::{Entry, Need};
        use toolcrab_platform::Permission;
        let entry = |need, state, needed| Entry {
            need,
            state,
            used: needed,
            needed,
        };
        let blocked = Permission::Missing { can_request: false };
        let not_asked = Permission::Missing { can_request: true };
        let items = permission_items(&[
            entry(Need::Accessibility, not_asked, true),
            entry(Need::Microphone, not_asked, true),
            entry(Need::LaunchAtLogin, blocked, true),
            entry(Need::Notifications, blocked, true),
        ]);
        let shown: Vec<_> = items.iter().map(|item| (item.id, item.target)).collect();
        assert_eq!(
            shown,
            [
                (
                    "microphone.missing",
                    Target::RequestPermission("microphone")
                ),
                (
                    "launch_at_login.blocked",
                    Target::RequestPermission("launch_at_login")
                ),
                (
                    "notifications.missing",
                    Target::RequestPermission("notifications")
                ),
            ],
            "Accessibility keeps its own item"
        );
        assert_eq!(items[2].text, "Notifications are off (Timer done)");
        assert_eq!(items[0].tone, Tone::Warning);
        assert_eq!(items[0].text, "Microphone access is off (dictation)");
        assert_eq!(
            permission_items(&[entry(Need::Microphone, blocked, true)]).len(),
            1,
            "blocked in the settings warns like not asked"
        );
        for quiet in [
            entry(Need::Microphone, not_asked, false),
            entry(Need::Microphone, Permission::Granted, true),
            entry(Need::Microphone, Permission::NotNeeded, true),
            entry(Need::LaunchAtLogin, blocked, false),
            entry(Need::LaunchAtLogin, Permission::Granted, true),
            entry(Need::Notifications, blocked, false),
            entry(Need::Notifications, Permission::Granted, true),
            entry(Need::Notifications, not_asked, true),
        ] {
            assert!(permission_items(&[quiet]).is_empty(), "{quiet:?}");
        }
    }

    #[test]
    fn denied_notifications_warn_until_dismissed_and_the_others_cannot_be() {
        use crate::permissions::{Entry, Need};
        let blocked = toolcrab_platform::Permission::Missing { can_request: false };
        let entry = |need| Entry {
            need,
            state: blocked,
            used: true,
            needed: true,
        };
        let items = permission_items(&[entry(Need::Microphone), entry(Need::Notifications)]);
        assert_eq!(
            items
                .iter()
                .map(|item| item.dismissible)
                .collect::<Vec<_>>(),
            [false, true]
        );
        let mut all = Attention::default();
        all.set(PERMISSIONS, items);
        let dismissed: Vec<State> = all.items().iter().map(Item::state).collect();
        assert_eq!(
            ids(&visible(&all, &dismissed)),
            ["microphone.missing"],
            "the microphone stays"
        );
        assert!(
            dismissed.iter().all(|d| still_dismissed(d, &all)),
            "the next recheck keeps it hidden"
        );
        let mut allowed = Attention::default();
        allowed.set(PERMISSIONS, permission_items(&[entry(Need::Microphone)]));
        assert!(
            still_dismissed(&dismissed[1], &allowed),
            "while away it waits; denied again: still hidden"
        );
    }

    #[test]
    fn the_clipboard_counts_likely_passwords_while_the_signal_is_on() {
        assert!(clipboard_items(0, true).is_empty(), "none left");
        assert!(clipboard_items(3, false).is_empty(), "signal off");
        assert!(clipboard_items(0, false).is_empty());
        let one = clipboard_items(1, true);
        assert_eq!(one.len(), 1);
        assert_eq!(
            (one[0].source, one[0].tone, one[0].target),
            (CLIPBOARD, Tone::Warning, Target::Tool(CLIPBOARD))
        );
        assert_eq!(one[0].text, "1 copy looks like a password");
        for count in [2, 5, 21] {
            assert_eq!(
                clipboard_items(count, true)[0].text,
                format!("{count} copies look like passwords")
            );
        }
        assert!(
            crate::capture::shows_clipboard(Some(CLIPBOARD)),
            "opens the clipboard tool"
        );
    }

    #[test]
    fn the_clipboard_item_sits_beside_homebrew_and_clears_alone() {
        let mut attention = Attention::default();
        attention.set(HOMEBREW, homebrew_items(Some(2), false, true));
        attention.set(CLIPBOARD, clipboard_items(1, true));
        assert_eq!(attention.count(), 2, "both reasons at once");
        attention.set(CLIPBOARD, clipboard_items(0, true));
        assert_eq!(attention.count(), 1);
        assert_eq!(attention.items()[0].source, HOMEBREW);
    }

    #[test]
    fn entries_an_agent_deleted_follow_the_password_item_and_read_in_each_language() {
        use toolcrab_clipboard::ui::contract::agent_delete_items;
        assert!(
            agent_delete_items(0, "codex", Some("Codex")).is_empty(),
            "no hold"
        );
        let mut items = clipboard_items(2, true);
        items.extend(agent_delete_items(3, "codex", Some("Codex")));
        let mut attention = Attention::default();
        attention.set(HOMEBREW, homebrew_items(Some(1), false, true));
        attention.set(CLIPBOARD, items);
        let ids: Vec<_> = attention.items().iter().map(|item| item.id).collect();
        assert_eq!(
            ids,
            [
                "homebrew.updates",
                "clipboard.likely_passwords",
                "clipboard.agent_delete"
            ]
        );
        let named = &attention.items()[2];
        assert_eq!(
            (named.source, named.target),
            (CLIPBOARD, Target::Tool(CLIPBOARD))
        );
        assert_eq!(
            named.text,
            "Codex deleted 3 clipboard entries — you can bring them back"
        );
        assert_eq!(text_in(named, "en"), named.text);
        assert_eq!(
            text_in(named, "uk"),
            "Codex видалив 3 записи буфера обміну — їх можна повернути"
        );
        assert_eq!(
            text_in(named, "ru"),
            "Codex удалил 3 записи буфера обмена — их можно вернуть"
        );
        let unnamed = &agent_delete_items(1, permission::UNNAMED, None)[0];
        assert_eq!(
            unnamed.text,
            "An agent deleted 1 clipboard entry — you can bring it back"
        );
        assert_eq!(text_in(unnamed, "en"), unnamed.text);
        assert_eq!(
            text_in(unnamed, "uk"),
            "Агент видалив 1 запис буфера обміну — його можна повернути"
        );
        for language in toolcrab_ui::i18n::LANGUAGES {
            for item in [named, unnamed] {
                let text = text_in(item, language.code);
                assert!(
                    !text.starts_with("attention.") && !text.contains("%{"),
                    "{} {text}",
                    language.code
                );
            }
        }
    }

    #[test]
    fn an_agent_listing_leaves_out_only_the_undo_of_agent_deletes() {
        use toolcrab_clipboard::ui::contract::agent_delete_items;
        let mut clipboard = clipboard_items(2, true);
        clipboard.extend(agent_delete_items(3, "codex", Some("Codex")));
        let mut agents = permission::attention_items(&["codex"]);
        agents.extend(once_items(&requests(&[("codex", "clipboard.list")])));
        let mut attention = Attention::default();
        attention.set(CLIPBOARD, clipboard);
        attention.set(permission::SOURCE, agents);
        let ids = |caller| -> Vec<String> {
            let listed = listing_for(&attention, caller);
            let items = listed["items"].as_array().unwrap().clone();
            assert_eq!(listed["count"], items.len());
            items.iter().map(|item| item["id"].to_string()).collect()
        };
        assert_eq!(ids(Caller::Cli).len(), 4);
        assert_eq!(listing_for(&attention, Caller::Cli), listing(&attention));
        assert_eq!(
            ids(Caller::Mcp),
            [
                "\"clipboard.likely_passwords\"",
                "\"agents.question\"",
                "\"agents.once\""
            ]
        );
    }

    #[test]
    fn a_failed_file_is_listed_without_its_name() {
        use toolcrab_launcher::ui::{Ran, contract::failed_items};
        let items = failed_items(Some((Ran::File, "Taxes 2026.pdf", 1)));
        assert_eq!(items[0].text, "Taxes 2026.pdf could not be opened");
        let mut attention = Attention::default();
        attention.set(items[0].source, items);
        for caller in [Caller::Mcp, Caller::Cli] {
            let listed = listing_for(&attention, caller);
            assert_eq!(listed["items"][0]["text"], "A file could not be opened");
            assert!(!listed.to_string().contains("Taxes"), "{listed}");
        }
    }

    #[test]
    fn a_broken_config_names_its_copy_until_it_is_seen() {
        assert!(
            config_items(None).is_empty(),
            "nothing broken, or already seen"
        );
        let copy = std::path::Path::new("/data/toolcrab/config.toml.broken.2");
        let items = config_items(Some(copy));
        assert_eq!(items.len(), 1);
        assert_eq!(
            (items[0].source, items[0].tone, items[0].target),
            (SETTINGS, Tone::Error, Target::RevealConfigCopy)
        );
        assert_eq!(
            items[0].text,
            "config.toml could not be read, so the defaults are in use; it was kept as config.toml.broken.2"
        );
        let mut attention = Attention::default();
        attention.set(HOMEBREW, homebrew_items(Some(2), false, true));
        attention.set(SETTINGS, items);
        let listed = &listing(&attention)["items"][1];
        assert_eq!(listed["id"], "settings.config_broken");
        assert_eq!(listed["severity"], "error");
        assert_eq!(listed["count"], serde_json::Value::Null);
        assert_eq!(
            listed["text"],
            attention.items()[1].text,
            "English, with the file name"
        );
        for language in toolcrab_ui::i18n::LANGUAGES {
            let text = text_in(&attention.items()[1], language.code);
            assert!(
                text.contains("config.toml.broken.2") && !text.contains("%{"),
                "{} {text}",
                language.code
            );
        }
        attention.set(SETTINGS, config_items(None));
        assert_eq!(attention.count(), 1, "seen: only Homebrew is left");
    }

    #[test]
    fn a_held_config_offers_to_save_until_the_user_does() {
        use crate::settings::Held;
        assert!(held_items(None, None).is_empty(), "nothing held");
        for (held, id, label) in [
            (
                Held::Unreadable,
                "settings.config_unreadable",
                "Start fresh",
            ),
            (Held::Unfit, "settings.config_unfit", "Copy and save"),
        ] {
            let items = held_items(Some(held), None);
            assert_eq!(items.len(), 1);
            assert_eq!(
                (items[0].id, items[0].tone, items[0].target),
                (id, Tone::Error, Target::SaveSettings)
            );
            assert!(!items[0].dismissible, "{id}");
            let mut attention = Attention::default();
            attention.set(SETTINGS, items);
            let listed = &listing(&attention)["items"][0];
            assert_eq!(listed["action"]["label"], label);
            let text = listed["text"].as_str().unwrap();
            assert!(text.contains("not saved"), "{text}");
            for language in toolcrab_ui::i18n::LANGUAGES {
                let text = text_in(&attention.items()[0], language.code);
                assert!(
                    text.contains("config.toml") && !text.contains("%{"),
                    "{} {text}",
                    language.code
                );
            }
        }
    }

    #[test]
    fn a_held_config_that_still_cannot_be_copied_says_why_nothing_was_saved() {
        use crate::settings::Held;
        let config = std::path::Path::new("/data/Toolcrab/config.toml");
        assert!(
            held_items(None, Some(config)).is_empty(),
            "nothing held: nothing to say"
        );
        for (held, label) in [
            (Held::Unreadable, "Start fresh"),
            (Held::Unfit, "Copy and save"),
        ] {
            let items = held_items(Some(held), Some(config));
            assert_eq!(items.len(), 1, "still one item: still held");
            assert_eq!(
                (items[0].id, items[0].tone, items[0].target),
                (
                    "settings.config_not_copied",
                    Tone::Error,
                    Target::SaveSettings
                )
            );
            assert!(!items[0].dismissible);
            assert_eq!(items[0].file.as_deref(), Some("/data/Toolcrab"));
            let mut attention = Attention::default();
            attention.set(SETTINGS, items);
            let listed = &listing(&attention)["items"][0];
            assert_eq!(listed["action"]["label"], label, "the same way out");
            assert_eq!(
                listed["text"],
                "No copy of config.toml could be made in /data/Toolcrab, so nothing was saved; \
                 free some space or allow writing to that folder, then try again"
            );
            for language in toolcrab_ui::i18n::LANGUAGES {
                let text = text_in(&attention.items()[0], language.code);
                assert!(
                    text.contains("config.toml")
                        && text.contains("/data/Toolcrab")
                        && !text.contains("%{"),
                    "{} {text}",
                    language.code
                );
            }
        }
    }

    #[test]
    fn a_failed_settings_write_shows_until_a_write_works() {
        assert!(
            unsaved_items(false).is_empty(),
            "saved, or nothing written yet"
        );
        let items = unsaved_items(true);
        assert_eq!(items.len(), 1);
        assert_eq!(
            (items[0].id, items[0].tone, items[0].target),
            ("settings.not_saved", Tone::Error, Target::SaveSettings)
        );
        assert!(
            !items[0].dismissible,
            "it stays while changes are not saved"
        );
        assert_eq!(
            items[0].text,
            "Settings could not be written to config.toml, so changes apply for this session only"
        );
        let mut attention = Attention::default();
        attention.set(SETTINGS, items);
        let listed = &listing(&attention)["items"][0];
        assert_eq!(listed["action"]["label"], "Try again");
        assert_eq!(listed["action"]["command"], serde_json::Value::Null);
        for language in toolcrab_ui::i18n::LANGUAGES {
            let text = text_in(&attention.items()[0], language.code);
            assert!(
                text.contains("config.toml") && !text.contains("%{"),
                "{} {text}",
                language.code
            );
        }
    }

    #[test]
    fn a_migrated_config_names_its_copy_until_it_is_seen() {
        assert!(
            migrated_items(None).is_empty(),
            "nothing migrated, or already seen"
        );
        let copy = std::path::Path::new("/data/toolcrab/config.toml.v0");
        let items = migrated_items(Some(copy));
        assert_eq!(items.len(), 1);
        assert_eq!(
            (items[0].source, items[0].tone, items[0].target),
            (SETTINGS, Tone::Warning, Target::RevealMigratedCopy)
        );
        assert_eq!(
            items[0].text,
            "Your settings were updated for this version of Toolcrab; the previous config.toml was kept as config.toml.v0"
        );
        let mut attention = Attention::default();
        attention.set(HOMEBREW, homebrew_items(Some(2), false, true));
        attention.set(SETTINGS, items);
        let listed = &listing(&attention)["items"][1];
        assert_eq!(listed["id"], "settings.config_migrated");
        assert_eq!(listed["severity"], "warning");
        assert_eq!(listed["count"], serde_json::Value::Null);
        assert_eq!(
            listed["text"],
            attention.items()[1].text,
            "English, with the file name"
        );
        for language in toolcrab_ui::i18n::LANGUAGES {
            let text = text_in(&attention.items()[1], language.code);
            assert!(
                text.contains("config.toml.v0") && !text.contains("%{"),
                "{} {text}",
                language.code
            );
        }
        attention.set(SETTINGS, migrated_items(None));
        assert_eq!(attention.count(), 1, "seen: only Homebrew is left");
    }

    fn ids(attention: &Attention) -> Vec<&'static str> {
        attention.items().iter().map(|item| item.id).collect()
    }

    /// Homebrew's `count` updates, a paused recording and, when `version` is given, an update
    /// to it.
    fn several(count: usize, version: Option<&str>) -> Attention {
        let mut attention = Attention::default();
        attention.set(HOMEBREW, homebrew_items(Some(count), false, true));
        attention.set(
            "dictation",
            toolcrab_dictation::ui::contract::paused_attention(true),
        );
        if let Some(version) = version {
            let update = Item {
                source: crate::update::view::SOURCE,
                id: "update.available",
                dismissible: true,
                version: Some(version.into()),
                ..item(crate::update::view::SOURCE, "update", Tone::Info)
            };
            attention.set(crate::update::view::SOURCE, vec![update]);
        }
        attention
    }

    #[test]
    fn a_dismissed_item_hides_until_its_count_or_version_changes() {
        let all = several(3, Some("1.2.0"));
        assert_eq!(visible(&all, &[]), all, "nothing dismissed");
        let homebrew = all.items()[0].state();
        let update = all.items()[2].state();
        assert_eq!(
            ids(&visible(&all, std::slice::from_ref(&homebrew))),
            ["dictation.paused", "update.available"]
        );
        assert_eq!(
            ids(&visible(
                &several(4, Some("1.2.0")),
                std::slice::from_ref(&homebrew)
            )),
            ["homebrew.updates", "dictation.paused", "update.available"],
            "one more update: back"
        );
        assert_eq!(
            ids(&visible(&several(2, None), std::slice::from_ref(&homebrew))),
            ["homebrew.updates", "dictation.paused"],
            "one fewer: back too"
        );
        let both = [homebrew, update];
        assert_eq!(ids(&visible(&all, &both)), ["dictation.paused"]);
        assert_eq!(
            ids(&visible(&several(3, Some("1.3.0")), &both)),
            ["dictation.paused", "update.available"],
            "a newer version: back"
        );
    }

    #[test]
    fn a_dismissed_dictation_failure_comes_back_only_with_a_new_failure() {
        use toolcrab_dictation::ui::contract::trouble_attention;
        use toolcrab_dictation_service::{Failure, Trouble, Why};
        let failed = |at: &[u64]| {
            let troubles: Vec<Trouble> = at
                .iter()
                .map(|&at_ms| Trouble {
                    id: format!("20261120T000000-000{at_ms}"),
                    why: Why::Decode(Failure::Decoder),
                    at_ms,
                })
                .collect();
            let mut attention = Attention::default();
            attention.set("dictation", trouble_attention(&troubles));
            attention
        };
        let one = failed(&[1]);
        let dismissed = [one.items()[0].state()];
        assert_eq!(visible(&one, &dismissed).count(), 0);
        assert_eq!(visible(&failed(&[1]), &dismissed).count(), 0, "the same");
        assert_eq!(
            visible(&failed(&[1, 2]), &dismissed).count(),
            1,
            "a new one"
        );
        assert_eq!(
            visible(&failed(&[2]), &dismissed).count(),
            1,
            "failed again"
        );
        assert_eq!(visible(&failed(&[]), &[]).count(), 0, "handled: gone");
        let listed = listing(&failed(&[1, 2]));
        assert_eq!(
            listed["items"][0],
            serde_json::json!({
                "id": "dictation.failed_decoder",
                "source": "dictation",
                "severity": "error",
                "count": 2,
                "text": "2 dictations were not decoded: the speech decoder failed",
                "action": { "label": "Try again", "command": "dictation.retry" },
                "dismissible": true,
            }),
            "no dictation's id or text"
        );
    }

    #[test]
    fn an_item_that_is_not_dismissible_is_never_hidden() {
        let all = several(1, None);
        let paused = &all.items()[1];
        assert!(!paused.dismissible, "its cause is live");
        let forged = paused.state();
        assert_eq!(visible(&all, &[forged]), all);
        let failed = homebrew_items(Some(1), true, true);
        assert!(!failed[0].dismissible, "an error is not dismissed");
    }

    #[test]
    fn the_button_count_and_the_tray_follow_the_visible_items() {
        let all = several(5, Some("2.0.0"));
        let dismissed = [all.items()[0].state(), all.items()[2].state()];
        let shown = visible(&all, &dismissed);
        assert_eq!((all.count(), shown.count()), (3, 1));
        assert_eq!(shown.highest(), Some(Tone::Warning));
        let mut info = several(5, Some("2.0.0"));
        info.set("dictation", Vec::new());
        assert_eq!(info.highest(), Some(Tone::Info));
        let hidden = visible(&info, &dismissed);
        assert_eq!(
            (hidden.count(), hidden.highest()),
            (0, None),
            "all dismissed"
        );
    }

    #[test]
    fn a_dismissal_waits_while_its_item_is_away_and_goes_once_it_says_something_else() {
        let all = several(3, Some("1.2.0"));
        let (homebrew, update) = (all.items()[0].state(), all.items()[2].state());
        let mut checking = all.clone();
        checking.set(crate::update::view::SOURCE, Vec::new());
        checking.set(HOMEBREW, homebrew_items(Some(3), true, true));
        assert_eq!(
            ids(&checking),
            ["homebrew.check_failed", "dictation.paused"]
        );
        for away in [&checking, &Attention::default()] {
            assert!(
                still_dismissed(&update, away),
                "the update is being checked"
            );
            assert!(still_dismissed(&homebrew, away), "one failed check");
        }
        let both = [homebrew.clone(), update.clone()];
        assert_eq!(
            ids(&visible(&all, &both)),
            ["dictation.paused"],
            "back unchanged: still hidden"
        );
        assert!(still_dismissed(&update, &all) && still_dismissed(&homebrew, &all));
        let newer = several(3, Some("1.3.0"));
        assert!(!still_dismissed(&update, &newer), "a new version");
        assert!(still_dismissed(&homebrew, &newer));
        let more = several(4, Some("1.2.0"));
        assert!(!still_dismissed(&homebrew, &more), "another count");
        assert!(still_dismissed(&update, &more));
        let kept: Vec<State> = both
            .into_iter()
            .filter(|d| still_dismissed(d, &newer))
            .collect();
        assert_eq!(
            ids(&visible(&several(3, Some("1.2.0")), &kept)),
            ["dictation.paused", "update.available"],
            "a forgotten dismissal stays forgotten when the old version comes back"
        );
    }

    #[test]
    fn the_quick_strip_reloads_only_when_the_button_comes_or_goes() {
        let none = Attention::default();
        let one = several(0, None);
        let two = several(2, None);
        assert_eq!((one.count(), two.count()), (1, 2));
        assert!(button_comes_or_goes(&none, &one), "the first item");
        assert!(button_comes_or_goes(&two, &none), "the last one dismissed");
        assert!(!button_comes_or_goes(&one, &two), "one more");
        assert!(!button_comes_or_goes(&two, &one), "one fewer");
        assert!(!button_comes_or_goes(&none, &none));
    }

    #[test]
    fn each_item_has_one_action_and_permissions_open_the_settings() {
        let paused = &toolcrab_dictation::ui::contract::paused_attention(true)[0];
        assert_eq!(
            paused.action(),
            Action {
                label: "attention.action.resume",
                command: Some("dictation.resume"),
            }
        );
        assert_eq!(paused.activity, Some("dictation.recording"));
        let homebrew = &homebrew_items(Some(2), false, true)[0];
        assert_eq!(
            (homebrew.action().label, homebrew.action().command),
            ("attention.action.open_homebrew", None)
        );
        assert!(homebrew.dismissible);
        let accessibility = &accessibility_items(false, true)[0];
        assert_eq!(accessibility.action(), OPEN_SETTINGS);
        assert!(!accessibility.dismissible);
        use crate::permissions::{Entry, Need};
        let microphone = &permission_items(&[Entry {
            need: Need::Microphone,
            state: toolcrab_platform::Permission::Missing { can_request: true },
            used: true,
            needed: true,
        }])[0];
        assert_eq!(
            (microphone.action(), microphone.dismissible),
            (OPEN_SETTINGS, false)
        );
        let config = &config_items(Some(std::path::Path::new("/c/config.toml.broken")))[0];
        assert_eq!(
            config.action().label,
            toolcrab_ui::attention::OPEN,
            "anything else opens its target"
        );
        let listed = listing(&several(1, None));
        assert_eq!(
            listed["items"][1]["action"],
            serde_json::json!({ "label": "Resume", "command": "dictation.resume" })
        );
        assert_eq!(listed["items"][1]["dismissible"], false);
    }

    #[test]
    fn the_header_row_takes_room_only_while_there_are_items() {
        assert_eq!(header_height(0), 0.0);
        assert_eq!(header_height(1), ROW_HEIGHT + tokens::GAP);
        assert_eq!(header_height(9), header_height(1));
    }

    /// The requests waiting after `calls` (agent key, command) each asked once.
    fn requests(calls: &[(&'static str, &str)]) -> Vec<once::Request> {
        let (mut waiting, now) = (once::Once::default(), std::time::Instant::now());
        for (index, &(agent, command)) in calls.iter().enumerate() {
            let args = serde_json::json!({ "n": index });
            let rules = vec![once::Rule::ClipboardReads];
            waiting.ask(now, agent, command, args, rules, || command.to_string());
        }
        waiting.waiting(now)
    }

    #[test]
    fn waiting_calls_are_one_item_that_names_a_single_agent_or_counts_them() {
        assert!(once_items(&[]).is_empty(), "nothing waits, no item");
        let one = once_items(&requests(&[("codex", "clipboard.list")]));
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].text, "Codex asks to allow 1 call");
        assert_eq!(one[0].agent.as_deref(), Some("codex"));
        let same = once_items(&requests(&[("codex", "clipboard.list"), ("codex", "a.b")]));
        assert_eq!(same[0].text, "Codex asks to allow 2 calls");
        let calls = [
            ("codex", "clipboard.list"),
            ("claude_code", "clipboard.list"),
            ("codex", "a.b"),
        ];
        let several = once_items(&requests(&calls));
        assert_eq!(several.len(), 1, "one item, not one per request");
        assert_eq!(several[0].text, "3 agent calls wait for your answer");
        assert_eq!(several[0].agent, None);
        let unnamed = once_items(&requests(&[(permission::UNNAMED, "clipboard.list")]));
        assert_eq!(unnamed[0].text, "1 agent call waits for your answer");
        for item in one.iter().chain(&several).chain(&unnamed) {
            assert_eq!((item.source, item.id), (permission::SOURCE, "agents.once"));
            assert_eq!(
                item.target,
                Target::SettingsPage(crate::settings_window::SettingsPage::AGENTS.0)
            );
            assert_eq!(item.tone, Tone::Warning);
        }
    }

    #[test]
    fn the_waiting_calls_item_follows_the_agent_questions_and_reads_in_each_language() {
        let mut items = permission::attention_items(&["codex"]);
        items.extend(once_items(&requests(&[("codex", "clipboard.list")])));
        let ids: Vec<_> = items.iter().map(|item| item.id).collect();
        assert_eq!(ids, ["agents.question", "agents.once"]);
        let one = &items[1];
        assert_eq!(text_in(one, "uk"), "Codex просить дозволити 1 виклик");
        assert_eq!(text_in(one, "ru"), "Codex просит разрешить 1 вызов");
        let several = &once_items(&requests(&[
            ("codex", "a.b"),
            ("claude_code", "a.b"),
            ("codex", "c.d"),
            ("claude_code", "c.d"),
            ("codex", "e.f"),
        ]))[0];
        assert_eq!(
            text_in(several, "uk"),
            "5 викликів агентів чекають на вашу відповідь"
        );
        assert_eq!(
            text_in(several, "ru"),
            "5 вызовов агентов ждут вашего ответа"
        );
        let mut attention = Attention::default();
        attention.set(permission::SOURCE, items);
        assert_eq!(
            listing(&attention)["items"][1]["text"],
            "Codex asks to allow 1 call"
        );
    }
}
