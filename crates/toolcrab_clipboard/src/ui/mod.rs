//! The clipboard section of the popover, the main window and the island (gpui + gpui-component).
//! Reads go through a [`ClipboardHandle`]; a change is a command sent through [`Dispatch`], the
//! same commands the CLI and MCP use, except what only the UI offers and what goes through the
//! handle: "never save from `<App>`", "always delete passwords from `<App>`", Keep, and the undo of
//! the two rules, of a password held back by a rule and of an agent's deletes. Keys are GPUI
//! actions bound to the section's key context (see [`init`]).

pub mod app_rules;
pub mod apps_logic;
pub mod cards;
pub mod cards_logic;
pub mod clear_logic;
pub mod contract;
mod file_look;
pub mod paste;
pub mod row;
pub mod secret_logic;
pub mod selection;

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use futures::StreamExt;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, Context, Entity, Image, ImageFormat, KeyBinding, ObjectFit,
    SharedString, Subscription, Task, Window, actions, div, img, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::tooltip::Tooltip;
use gpui_component::{
    ActiveTheme, Disableable, Icon, IconName, Selectable, Sizable, h_flex, v_flex,
};
use serde_json::json;
use toolcrab_core::Command;
use toolcrab_platform::AppId;

use toolcrab_ui::clicks::OnFirstClick;
use toolcrab_ui::paste::{effective_paste, paste_after_close};
use toolcrab_ui::rows::Rows;
use toolcrab_ui::{
    CloseSection, DebugLog, Lucide, Presentation, QuickItem, QuickShape, Section, icon_button, t,
    tokens,
};

use crate::ClipboardHandle;
use crate::service::{AppRule, Entry, PASSWORD_UNDO_WINDOW, PasswordMode, matches_shown};
use apps_logic::{
    Banner, UNDO_BAR_HEIGHT, UNDO_WINDOW, action_label, agent_banner, app_name, clear_text,
    deletion_text, kind_label, shown_banner,
};
use cards_logic::placeholder_bars;
use cards_logic::{FileChecks, OpenTarget, open_target, open_tooltip};
use clear_logic::{CONFIRM_WINDOW, ClearArm, ClearClick};
use paste::{plain_tooltip, row_tooltip, shows_plain_button};
use row::{Row, RowContent};
use secret_logic::{
    ContentLook, EntryActions, HeldBar, content_look, deletes_in, entry_actions, held_bar,
    hover_change, passwords_rule_label,
};
use selection::Selection;

const CONTEXT: &str = "ClipboardSection";

actions!(
    clipboard,
    [
        /// Select the row above.
        SelectPrevious,
        /// Select the row below.
        SelectNext,
        /// Copy the selected row and close; the main window stays.
        CopySelected,
        /// Copy the selected row without its formatting and close; the main window stays.
        CopySelectedPlain,
        /// Delete the selected row.
        DeleteSelected,
        /// Pin or unpin the selected row.
        TogglePinSelected,
        /// Clear the search, or close when it is empty.
        Dismiss,
    ]
);

/// Copy the `n`-th visible row (1-based) and close (the main window stays); `plain`: without its
/// formatting.
#[derive(Clone, PartialEq, Eq, serde::Deserialize, gpui::Action)]
#[action(namespace = clipboard, no_json)]
pub struct CopyNth {
    pub n: usize,
    #[serde(default)]
    pub plain: bool,
}

const NUMBER_KEYS: [&str; 9] = [
    toolcrab_ui::primary!("1"),
    toolcrab_ui::primary!("2"),
    toolcrab_ui::primary!("3"),
    toolcrab_ui::primary!("4"),
    toolcrab_ui::primary!("5"),
    toolcrab_ui::primary!("6"),
    toolcrab_ui::primary!("7"),
    toolcrab_ui::primary!("8"),
    toolcrab_ui::primary!("9"),
];
/// The same with ⇧: choose without formatting.
const PLAIN_NUMBER_KEYS: [&str; 9] = [
    toolcrab_ui::primary!("shift-1"),
    toolcrab_ui::primary!("shift-2"),
    toolcrab_ui::primary!("shift-3"),
    toolcrab_ui::primary!("shift-4"),
    toolcrab_ui::primary!("shift-5"),
    toolcrab_ui::primary!("shift-6"),
    toolcrab_ui::primary!("shift-7"),
    toolcrab_ui::primary!("shift-8"),
    toolcrab_ui::primary!("shift-9"),
];

/// Registers the section's key bindings. Call once, after `gpui_component::init`.
pub fn init(cx: &mut App) {
    cx.bind_keys(key_bindings());
}

/// Every key is bound twice: for the section, and for the search field inside it. The field
/// binds up, down, enter, escape and cmd-backspace itself; GPUI prefers the binding of the
/// deepest context, and at equal depth the one registered last, so ours must name the field's
/// context and come after gpui-component's.
///
/// The island's cards ([`cards::ClipboardCards`]) move the selection with ← / → instead of ↑ / ↓;
/// there the search field gives up its cursor keys to the cards.
fn key_bindings() -> Vec<KeyBinding> {
    let mut bindings = Vec::new();
    let contexts = [
        (CONTEXT, "up", "down"),
        ("ClipboardSection > Input", "up", "down"),
        (cards::CONTEXT, "left", "right"),
        ("ClipboardCards > Input", "left", "right"),
    ];
    for (context, previous, next) in contexts {
        bindings.push(KeyBinding::new(previous, SelectPrevious, Some(context)));
        bindings.push(KeyBinding::new(next, SelectNext, Some(context)));
        bindings.push(KeyBinding::new("enter", CopySelected, Some(context)));
        bindings.push(KeyBinding::new(
            "shift-enter",
            CopySelectedPlain,
            Some(context),
        ));
        bindings.push(KeyBinding::new(
            toolcrab_ui::primary!("backspace"),
            DeleteSelected,
            Some(context),
        ));
        bindings.push(KeyBinding::new(
            toolcrab_ui::primary!("p"),
            TogglePinSelected,
            Some(context),
        ));
        bindings.push(KeyBinding::new("escape", Dismiss, Some(context)));
        for (plain, keys) in [(false, NUMBER_KEYS), (true, PLAIN_NUMBER_KEYS)] {
            for (index, keys) in keys.into_iter().enumerate() {
                let n = index + 1;
                bindings.push(KeyBinding::new(keys, CopyNth { n, plain }, Some(context)));
            }
        }
    }
    bindings
}

/// Runs a command in the app; true when it succeeded. The app reports errors itself.
pub type Dispatch = Rc<dyn Fn(Command, &mut App) -> bool>;

/// App icons are fetched at this size: sharp at 2× up to 32 points.
const APP_ICON_PIXELS: u32 = 64;

/// How an app is shown next to its copies and in the settings.
#[derive(Clone)]
pub struct AppLook {
    pub name: SharedString,
    /// `None` while it loads, or when the app is not installed.
    pub icon: Option<Arc<Image>>,
}

/// The history as a GPUI entity, refreshed whenever the service reports a change.
pub struct ClipboardModel {
    handle: ClipboardHandle,
    entries: Vec<Entry>,
    /// Whether choosing an entry pastes it ([`toolcrab_ui::paste::wants_paste`]), kept here by
    /// the app.
    paste_on_select: bool,
    /// Fetched once (off the main thread) for the entries' and the rules' apps.
    looks: HashMap<AppId, AppLook>,
    /// The undo bar of "never save from `<App>`", in every view of the history.
    banner: Option<Banner>,
    /// Ends the undo window; dropping it cancels the timer.
    banner_timer: Option<Task<()>>,
    /// The bar of entries an agent deleted, while the service holds them ([`agent_banner`]).
    agent_bar: Option<Banner>,
    /// Takes `agent_bar` away at its `until`; dropping it cancels the timer.
    agent_timer: Option<Task<()>>,
    /// Display names of agent keys, given by the app; without it every agent is unnamed.
    agent_names: Option<AgentNames>,
    /// `[clipboard] privacy`, kept here by the app; every history view reads it.
    privacy: bool,
    /// Saves privacy mode after the history's own toggle changed it.
    on_privacy_change: Option<OnPrivacyChange>,
}

/// Saves privacy mode (`true`: on); runs on the main thread after the model changed.
pub type OnPrivacyChange = Rc<dyn Fn(bool, &mut App)>;

/// The display name of an agent's settings key; `None` for an unnamed agent.
pub type AgentNames = Rc<dyn Fn(&str) -> Option<String>>;

impl ClipboardModel {
    /// Creates the model and starts listening for history changes. Create it once per app.
    ///
    /// Decision record: `docs/adr/0062-main-thread-boundary.md`.
    pub fn new(handle: ClipboardHandle, cx: &mut App) -> Entity<Self> {
        let (sender, mut changes) = futures::channel::mpsc::unbounded::<()>();
        handle.on_change(move || {
            let _ = sender.unbounded_send(());
        });
        let model = cx.new(|cx| {
            let mut model = Self {
                entries: handle.entries(),
                handle,
                paste_on_select: true,
                looks: HashMap::new(),
                banner: None,
                banner_timer: None,
                agent_bar: None,
                agent_timer: None,
                agent_names: None,
                privacy: false,
                on_privacy_change: None,
            };
            model.load_looks(cx);
            model.sync_agent_delete(cx);
            model
        });
        let weak = model.downgrade();
        cx.spawn(async move |cx| {
            while changes.next().await.is_some() {
                let refreshed = weak.update(cx, |model, cx| {
                    model.entries = model.handle.entries();
                    model.load_looks(cx);
                    model.sync_held(cx);
                    model.sync_agent_delete(cx);
                    cx.notify();
                });
                if refreshed.is_err() {
                    return;
                }
            }
        })
        .detach();
        model
    }
}

impl ClipboardModel {
    /// Whether "Clear all" has something to remove ([`can_clear`]).
    fn can_clear(&self) -> bool {
        can_clear(&self.entries, self.handle.damaged_files())
    }

    /// [`deletion_text`] for the history as it is saved now.
    fn deletion_text(&self, text: String) -> String {
        deletion_text(text, self.handle.saving_off())
    }

    /// The entries as the model shows them: pinned first, then newest first.
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Whether choosing an entry should also paste it (the setting; the permission is
    /// checked when choosing).
    pub fn set_paste_on_select(&mut self, on: bool) {
        self.paste_on_select = on;
    }

    /// True when choosing an entry pastes it now: the setting is on and the system allows it.
    pub fn pastes(&self) -> bool {
        effective_paste(
            self.paste_on_select,
            toolcrab_platform::accessibility_granted(),
        )
    }

    pub fn handle(&self) -> &ClipboardHandle {
        &self.handle
    }

    /// Whether privacy mode hides the entries' content.
    pub fn privacy(&self) -> bool {
        self.privacy
    }

    /// Applies privacy mode (the setting) to every view; does not save it.
    pub fn set_privacy(&mut self, on: bool, cx: &mut Context<Self>) {
        self.privacy = on;
        cx.notify();
    }

    /// Called with the new value when the history's toggle changes privacy mode.
    pub fn set_on_privacy_change(&mut self, save: OnPrivacyChange) {
        self.on_privacy_change = Some(save);
    }

    /// Names agents in the bar of their deletes.
    pub fn set_agent_names(&mut self, names: AgentNames, cx: &mut Context<Self>) {
        self.agent_names = Some(names);
        self.agent_bar = None;
        self.sync_agent_delete(cx);
    }

    /// How `app` is shown: its name and icon once fetched, else the end of its id.
    pub fn app_look(&self, app: &AppId) -> AppLook {
        self.looks.get(app).cloned().unwrap_or_else(|| AppLook {
            name: app_name(app, None).into(),
            icon: None,
        })
    }

    /// Fetches the name and icon of every entry's app and every app of either per-app list
    /// not asked for yet.
    /// Each fetch redraws the windows, as the settings page does not observe this model.
    pub fn load_looks(&mut self, cx: &mut Context<Self>) {
        let apps: BTreeSet<AppId> = self
            .entries
            .iter()
            .filter_map(|entry| entry.app().cloned())
            .chain(self.handle.app_rules().into_keys())
            .chain(self.handle.select_app_rules().into_keys())
            .collect();
        for app in apps {
            if self.looks.contains_key(&app) {
                continue;
            }
            self.looks.insert(app.clone(), self.app_look(&app));
            cx.spawn(async move |model, cx| {
                let lookup = app.clone();
                let found = cx
                    .background_executor()
                    .spawn(
                        async move { toolcrab_platform::installed_app(&lookup, APP_ICON_PIXELS) },
                    )
                    .await;
                let Some(found) = found else { return };
                let look = AppLook {
                    name: app_name(&app, Some(&found.name)).into(),
                    icon: found
                        .icon_png
                        .map(|png| Arc::new(Image::from_bytes(ImageFormat::Png, png))),
                };
                let _ = model.update(cx, |model, cx| {
                    model.looks.insert(app, look);
                    cx.notify();
                    cx.refresh_windows();
                });
            })
            .detach();
        }
    }

    /// The one bar to show above the history ([`shown_banner`]).
    pub fn banner(&self) -> Option<&Banner> {
        shown_banner(self.banner.as_ref(), self.agent_bar.as_ref())
    }

    /// The bar of entries an agent deleted, while they can be brought back.
    pub fn agent_bar(&self) -> Option<&Banner> {
        self.agent_bar.as_ref()
    }

    /// The entries marked as likely passwords now.
    pub fn likely_count(&self) -> usize {
        self.entries.iter().filter(|e| e.is_likely_secret()).count()
    }

    /// The buttons `entry` shows besides Delete.
    pub fn actions(&self, entry: &Entry) -> EntryActions {
        let mode = self.handle.secret_settings().mode;
        entry_actions(entry, &self.entries, &self.handle.app_rules(), mode)
    }

    /// The "deleted in N m" hint of `entry` at `now`, while auto delete will remove it.
    pub fn deletes_in(&self, entry: &Entry, now: u64) -> Option<String> {
        let mode = self.handle.secret_settings().mode;
        deletes_in(entry, now, mode == PasswordMode::Expire)
    }

    /// "Never save from `<App>`" (`rule` [`AppRule::Never`]) or "Always delete passwords from
    /// `<App>`" ([`AppRule::Passwords`]) on `entry`: takes the entry out and sets the rule, with
    /// Undo for [`UNDO_WINDOW`]. Does nothing for an entry that does not show that button.
    pub fn start_rule(&mut self, entry: &Entry, rule: AppRule, cx: &mut Context<Self>) {
        let actions = self.actions(entry);
        let shown = match rule {
            AppRule::Never => actions.never_save,
            AppRule::Passwords => actions.passwords_rule,
        };
        let Some(app) = entry.app().filter(|_| shown) else {
            return;
        };
        let name = self.app_look(app).name.to_string();
        let taken = match rule {
            AppRule::Never => self.handle.never_save(&entry.id),
            AppRule::Passwords => self.handle.delete_passwords_from(&entry.id),
        };
        let banner = |app| match rule {
            AppRule::Never => Banner::Undo { app, name },
            AppRule::Passwords => Banner::PasswordsRule { app, name },
        };
        match taken {
            Ok(Some(app)) => self.show_banner(banner(app.to_string()), UNDO_WINDOW, cx),
            Ok(None) => {}
            Err(error) => log::error!("{error:#}"),
        }
        cx.notify();
    }

    /// "Keep" on a likely password: it becomes a normal entry.
    pub fn keep(&mut self, entry: &Entry) {
        if let Err(error) = self.handle.keep_secret(&entry.id) {
            log::error!("{error:#}");
        }
    }

    /// Shows `banner` until `window` ends (or another bar replaces it).
    fn show_banner(&mut self, banner: Banner, window: std::time::Duration, cx: &mut Context<Self>) {
        self.banner = Some(banner);
        self.banner_timer = Some(cx.spawn(async move |model, cx| {
            cx.background_executor().timer(window).await;
            let _ = model.update(cx, |model, cx| model.dismiss_banner(cx));
        }));
    }

    /// Follows the service's held password: its bar comes and goes with it.
    fn sync_held(&mut self, cx: &mut Context<Self>) {
        let held = self.handle.held_password();
        match held_bar(self.banner.as_ref(), held.as_ref()) {
            HeldBar::Show(held) => {
                let banner = if held.skipped {
                    Banner::Skipped { id: held.id }
                } else {
                    let name = held
                        .app
                        .as_ref()
                        .map_or_else(String::new, |app| self.app_look(app).name.to_string());
                    Banner::Held {
                        id: held.id,
                        app: held.app.map(|app| app.to_string()).unwrap_or_default(),
                        name,
                    }
                };
                self.show_banner(banner, PASSWORD_UNDO_WINDOW, cx);
            }
            HeldBar::Clear => {
                self.banner_timer = None;
                self.banner = None;
            }
            HeldBar::Keep => {}
        }
    }

    /// Follows what an agent's deletes hold; ending a hold does not notify, so a timer takes
    /// the bar away at its `until`.
    fn sync_agent_delete(&mut self, cx: &mut Context<Self>) {
        let names = self.agent_names.clone();
        let bar = agent_banner(
            self.handle.agent_delete().as_ref(),
            self.handle.saving_off(),
            Instant::now(),
            |key| names.as_ref().and_then(|names| names(key)),
        );
        if bar == self.agent_bar {
            return;
        }
        self.agent_timer = match &bar {
            Some(Banner::AgentDelete { until, .. }) => {
                let until = *until;
                Some(cx.spawn(async move |model, cx| {
                    let left = until.saturating_duration_since(Instant::now());
                    cx.background_executor().timer(left).await;
                    let _ = model.update(cx, |model, cx| {
                        model.sync_agent_delete(cx);
                        cx.notify();
                    });
                }))
            }
            _ => None,
        };
        self.agent_bar = bar;
    }

    /// Undo on the agent's bar: every entry its deletes hold comes back.
    pub fn undo_agent_delete(&mut self, cx: &mut Context<Self>) {
        self.agent_timer = None;
        self.agent_bar = None;
        if let Err(error) = self.handle.undo_agent_delete() {
            log::error!("{error:#}");
        }
        cx.notify();
    }

    /// The bar's button: Keep stores a skipped password, Undo brings back the entry (and the
    /// app's saving).
    pub fn undo_never_save(&mut self, cx: &mut Context<Self>) {
        let keep = matches!(self.banner, Some(Banner::Skipped { .. }));
        self.banner_timer = None;
        self.banner = None;
        let done = if keep {
            self.handle.keep_held()
        } else {
            self.handle.undo_never_save()
        };
        if let Err(error) = done {
            log::error!("{error:#}");
        }
        cx.notify();
    }

    /// The end of the undo window: the bar goes, the pending undo ends (its files are deleted).
    pub fn dismiss_banner(&mut self, cx: &mut Context<Self>) {
        self.end_undo();
        self.banner = None;
        cx.notify();
    }

    fn end_undo(&mut self) {
        self.banner_timer = None;
        if self.banner.is_some() {
            self.handle.finish_never_save();
        }
    }
}

/// The bar above the history while an app rule, a held password or an agent's deletes offer
/// Undo.
fn banner_bar(model: &Entity<ClipboardModel>, cx: &App) -> Option<AnyElement> {
    let banner = model.read(cx).banner()?.clone();
    let theme = cx.theme();
    let model = model.clone();
    Some(
        div()
            .flex_none()
            .rounded(px(tokens::RADIUS_CONTROL))
            .bg(theme.secondary)
            .border_1()
            .border_color(theme.border)
            .h(px(UNDO_BAR_HEIGHT))
            .px_2()
            .flex()
            .gap_2()
            .items_center()
            .text_size(px(tokens::TEXT_SMALL))
            .child(div().flex_1().min_w_0().truncate().child(banner.text()))
            .child(
                Button::new("clipboard-undo-never")
                    .label(banner.button())
                    .xsmall()
                    .on_first_click(row_click(move |cx| {
                        model.update(cx, |model, cx| match banner {
                            Banner::AgentDelete { .. } => model.undo_agent_delete(cx),
                            _ => model.undo_never_save(cx),
                        });
                    })),
            )
            .into_any_element(),
    )
}

/// The "Never save from `<App>`" ([`AppRule::Never`]) or "Always delete passwords from `<App>`"
/// ([`AppRule::Passwords`]) button of an entry; `None` unless `shown`.
fn rule_button(
    model: &Entity<ClipboardModel>,
    entry: &Entry,
    rule: AppRule,
    shown: bool,
    id: SharedString,
    cx: &App,
) -> Option<Button> {
    let app = entry.app().filter(|_| shown)?;
    let name = model.read(cx).app_look(app).name;
    let (icon, label) = match rule {
        AppRule::Never => (Lucide::Ban, action_label(&name)),
        AppRule::Passwords => (Lucide::Lock, passwords_rule_label(&name)),
    };
    let model = model.clone();
    let entry = entry.clone();
    let selector = id.to_string();
    Some(
        icon_button(id, icon, label)
            .debug_selector(move || selector)
            .on_first_click(row_click(move |cx| {
                model.update(cx, |model, cx| model.start_rule(&entry, rule, cx));
            })),
    )
}

/// The buttons of a likely password after its eye: Keep, the app rules it offers, and Delete
/// as the primary one. `prefix` keeps the element ids apart between views.
fn likely_buttons(
    model: &Entity<ClipboardModel>,
    dispatch: &Dispatch,
    entry: &Entry,
    actions: EntryActions,
    prefix: &str,
    cx: &App,
) -> Vec<Button> {
    let id = |what: &str| SharedString::from(format!("{prefix}{what}-{}", entry.id));
    let mut buttons = Vec::new();
    let keep_model = model.clone();
    let kept = entry.clone();
    let selector = id("keep").to_string();
    buttons.push(
        icon_button(id("keep"), IconName::Check, t!("clipboard.password.keep"))
            .debug_selector(move || selector)
            .on_first_click(row_click(move |cx| {
                keep_model.update(cx, |model, _| model.keep(&kept));
            })),
    );
    let rule = |rule, shown, what| rule_button(model, entry, rule, shown, id(what), cx);
    buttons.extend(rule(
        AppRule::Passwords,
        actions.passwords_rule,
        "passwords",
    ));
    buttons.extend(rule(AppRule::Never, actions.never_save, "never"));
    let selector = id("delete").to_string();
    buttons.push(
        Button::new(id("delete"))
            .debug_selector(move || selector)
            .icon(IconName::Close)
            .primary()
            .xsmall()
            .size(px(tokens::ICON_BUTTON))
            .tooltip(toolcrab_ui::tooltip::text(
                model
                    .read(cx)
                    .deletion_text(t!("clipboard.password.delete")),
            ))
            .on_first_click(delete_click(dispatch.clone(), entry.id.clone())),
    );
    buttons
}

/// `run` for a button on an entry, attached with [`OnFirstClick`]: the click is kept from the
/// handler of the entry. The later clicks of a row reach the entry, which takes only a first one
/// too.
///
/// Decision record: `docs/adr/0040-launcher-double-click.md`.
fn row_click(run: impl Fn(&mut App) + 'static) -> impl Fn(&ClickEvent, &mut Window, &mut App) {
    move |_, _, cx| {
        cx.stop_propagation();
        run(cx);
    }
}

/// The [`row_click`] that deletes the entry `id`.
fn delete_click(dispatch: Dispatch, id: String) -> impl Fn(&ClickEvent, &mut Window, &mut App) {
    row_click(move |cx| {
        dispatch(command(crate::DELETE, &id), cx);
    })
}

/// The eye of a likely password; `flip` changes what this window shows, once for a row of clicks.
fn reveal_button(
    id: SharedString,
    revealed: bool,
    flip: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Button {
    let (icon, tooltip) = if revealed {
        (IconName::EyeOff, t!("clipboard.password.hide"))
    } else {
        (IconName::Eye, t!("clipboard.password.reveal"))
    };
    let selector = id.to_string();
    icon_button(id, icon, tooltip)
        .debug_selector(move || selector)
        .on_first_click(flip)
}

/// "Looks like a password", in the warning colour, where a likely password's app chip sits.
fn likely_label(warning: gpui::Hsla) -> gpui::Div {
    div()
        .flex_none()
        .text_size(px(tokens::TEXT_SMALL))
        .text_color(warning)
        .whitespace_nowrap()
        .child(t!("clipboard.password.likely"))
}

/// What sits where an entry's app is shown: a text's app, or the kind of an image or files
/// (a label, no icon).
fn entry_look(model: &Entity<ClipboardModel>, entry: &Entry, cx: &App) -> Option<AppLook> {
    if let Some(label) = kind_label(&entry.kind) {
        return Some(AppLook {
            name: label.into(),
            icon: None,
        });
    }
    entry.app().map(|app| model.read(cx).app_look(app))
}

/// An app's icon (`size` points), or its name when there is no icon or `with_name`; nothing
/// for an entry without a source app.
fn app_badge(
    look: Option<AppLook>,
    size: f32,
    with_name: bool,
    id: SharedString,
    muted: gpui::Hsla,
) -> Option<AnyElement> {
    let look = look?;
    let name = look.name.clone();
    let show_name = with_name || look.icon.is_none();
    Some(
        h_flex()
            .id(id)
            .flex_none()
            .min_w_0()
            .gap_1()
            .items_center()
            .text_size(px(tokens::TEXT_SMALL))
            .text_color(muted)
            .when_some(look.icon, |this, icon| {
                this.child(
                    img(icon)
                        .size(px(size))
                        .flex_none()
                        .object_fit(ObjectFit::Contain),
                )
            })
            .when(show_name, |this| {
                this.child(div().max_w(px(96.0)).truncate().child(look.name))
            })
            .when(!show_name, |this| {
                this.tooltip(move |window, cx| {
                    Tooltip::new(toolcrab_ui::tooltip::text(name.clone())).build(window, cx)
                })
            })
            .into_any_element(),
    )
}

/// The mark of an entry copied on select; its tooltip says so.
fn selection_mark(id: SharedString, muted: gpui::Hsla) -> AnyElement {
    div()
        .id(id)
        .flex_none()
        .child(Icon::from(Lucide::TextCursor).small().text_color(muted))
        .tooltip(|window, cx| {
            Tooltip::new(toolcrab_ui::tooltip::text(t!("clipboard.entry.selection")))
                .build(window, cx)
        })
        .into_any_element()
}

fn delete_tooltip(model: &Entity<ClipboardModel>, cx: &App) -> String {
    model.read(cx).deletion_text(t!("clipboard.entry.delete"))
}

/// True when there is something for "Clear all" to remove: an unpinned entry, or `damaged` history
/// files kept aside, which a clear deletes too.
pub fn can_clear(entries: &[Entry], damaged: usize) -> bool {
    damaged > 0 || entries.iter().any(|entry| !entry.pinned)
}

/// The "Clear all" button of the popover list and the island cards, one per view: the first
/// click arms it (see [`ClearArm`]), a second click runs `clipboard.clear` (pinned entries stay).
/// Disabled unless [`can_clear`].
struct ClearButton {
    model: Entity<ClipboardModel>,
    dispatch: Dispatch,
    arm: ClearArm,
    /// Disarms the button when [`CONFIRM_WINDOW`] is over; dropped with the button.
    expiry: Option<Task<()>>,
    _subscription: Subscription,
}

impl ClearButton {
    fn new(model: Entity<ClipboardModel>, dispatch: Dispatch, cx: &mut Context<Self>) -> Self {
        Self {
            _subscription: cx.observe(&model, |_, _, cx| cx.notify()),
            model,
            dispatch,
            arm: ClearArm::default(),
            expiry: None,
        }
    }

    fn click(&mut self, cx: &mut Context<Self>) {
        let enabled = self.model.read(cx).can_clear();
        match self.arm.click(Instant::now(), enabled) {
            ClearClick::Ignore => {}
            ClearClick::Arm => {
                self.expiry = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(CONFIRM_WINDOW).await;
                    let _ = this.update(cx, |this, cx| this.disarm(cx));
                }));
            }
            ClearClick::Clear => {
                self.expiry = None;
                (self.dispatch)(Command::new(crate::CLEAR, json!({})), cx);
            }
        }
        cx.notify();
    }

    fn disarm(&mut self, cx: &mut Context<Self>) {
        self.arm.disarm();
        self.expiry = None;
        cx.notify();
    }
}

impl Render for ClearButton {
    /// Decision record: `docs/adr/0054-clipboard-rows-and-cards.md`.
    /// Decision record: `docs/adr/0057-gpui-and-toolkit-workarounds.md`.
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let enabled = self.model.read(cx).can_clear();
        if !enabled {
            self.arm.disarm();
            self.expiry = None;
        }
        let armed = self.arm.armed(Instant::now());
        let look = |id: &'static str, armed: bool| {
            let button = Button::new(id).xsmall();
            if armed {
                button.danger().label(t!("clipboard.section.clear_confirm"))
            } else {
                button.ghost().label(t!("clipboard.section.clear"))
            }
        };
        let cell = || h_flex().row_start(1).col_start(1);
        let tooltip = if armed {
            t!("clipboard.section.clear_confirm_tooltip")
        } else {
            t!("clipboard.section.clear_tooltip")
        };
        let model = self.model.read(cx);
        let tooltip = model.deletion_text(clear_text(tooltip, model.handle.damaged_files()));
        div()
            .id("clipboard-clear-hover")
            .flex_none()
            .grid()
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if !hovered && this.arm.armed(Instant::now()) {
                    this.disarm(cx);
                }
            }))
            .child(
                cell()
                    .invisible()
                    .child(look("clipboard-clear-size-idle", false)),
            )
            .child(
                cell()
                    .invisible()
                    .child(look("clipboard-clear-size-armed", true)),
            )
            .child(
                cell().child(
                    look("clipboard-clear", armed)
                        .w_full()
                        .tooltip(toolcrab_ui::tooltip::text(tooltip))
                        .disabled(!enabled)
                        .debug_selector(|| "clipboard-clear".into())
                        .on_first_click(cx.listener(|this, _, _, cx| this.click(cx))),
                ),
            )
    }
}

/// The "Privacy mode" toggle in the header of every history view: flips the mode in the
/// model (so every view follows at once) and hands the new value to [`OnPrivacyChange`].
fn privacy_button(model: &Entity<ClipboardModel>, id: &'static str, cx: &App) -> Button {
    let on = model.read(cx).privacy();
    let (icon, tooltip) = if on {
        (IconName::EyeOff, t!("clipboard.section.privacy_on"))
    } else {
        (IconName::Eye, t!("clipboard.section.privacy_off"))
    };
    let model = model.clone();
    icon_button(id, icon, tooltip)
        .selected(on)
        .debug_selector(move || id.into())
        .on_first_click(move |_, _, cx| {
            cx.stop_propagation();
            toggle_privacy(&model, cx);
        })
}

/// Flips privacy mode in the model and hands the new value to [`OnPrivacyChange`].
fn toggle_privacy(model: &Entity<ClipboardModel>, cx: &mut App) {
    let (on, save) = model.update(cx, |model, cx| {
        let on = !model.privacy;
        model.set_privacy(on, cx);
        (on, model.on_privacy_change.clone())
    });
    if let Some(save) = save {
        save(on, cx);
    }
}

/// The id of the privacy mode quick item in `[popover] quick` and `[island] quick`.
pub const PRIVACY_QUICK_ID: &str = "clipboard.privacy";

/// The privacy mode quick item's tooltip for a state.
pub fn privacy_quick_tooltip(on: bool) -> String {
    if on {
        t!("clipboard.quick.privacy.enabled")
    } else {
        t!("clipboard.quick.privacy.disabled")
    }
}

/// The privacy mode quick item: the same toggle as the history header's, in the quick strip.
pub fn privacy_quick_item(model: Entity<ClipboardModel>, cx: &mut App) -> QuickItem {
    let view = cx.new(|cx| PrivacyQuickButton::new(model, cx));
    QuickItem {
        id: PRIVACY_QUICK_ID,
        title_key: toolcrab_ui::key!("clipboard.quick.privacy.title"),
        view: view.into(),
        shape: QuickShape::TOGGLE,
    }
}

struct PrivacyQuickButton {
    model: Entity<ClipboardModel>,
    _subscription: Subscription,
}

impl PrivacyQuickButton {
    fn new(model: Entity<ClipboardModel>, cx: &mut Context<Self>) -> Self {
        let subscription = cx.observe(&model, |_, _, cx| cx.notify());
        Self {
            model,
            _subscription: subscription,
        }
    }
}

impl Render for PrivacyQuickButton {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let on = self.model.read(cx).privacy();
        let icon = if on { IconName::EyeOff } else { IconName::Eye };
        let model = self.model.clone();
        toolcrab_ui::quick_toggle(
            "quick-clipboard-privacy",
            icon,
            on,
            false,
            privacy_quick_tooltip(on),
        )
        .debug_selector(|| "quick-clipboard-privacy".into())
        .on_first_click(move |_, _, cx| toggle_privacy(&model, cx))
    }
}

/// One muted bar standing for a hidden line, `width` a fraction of the line.
fn placeholder_bar(width: f32, color: gpui::Hsla) -> gpui::Div {
    div()
        .h(px(6.0))
        .w(gpui::relative(width))
        .rounded_full()
        .bg(color)
}

pub fn pin_tooltip(pinned: bool) -> String {
    if pinned {
        t!("clipboard.entry.unpin")
    } else {
        t!("clipboard.entry.pin")
    }
}

/// Height the section needs for `rows` visible rows (search field, gap, rows or the empty
/// text), so the popover can size itself to fit. An undo bar shows above the rows,
/// which scroll to make room.
pub fn section_height(rows: usize) -> f32 {
    let list = match rows {
        0 => tokens::EMPTY_STATE_HEIGHT,
        rows => rows as f32 * tokens::ROW_HEIGHT + (rows - 1) as f32 * tokens::ROW_GAP,
    };
    tokens::SEARCH_HEIGHT + tokens::GAP + list
}

/// The clipboard's section: the list for the popover and the main window, the cards for the island.
/// `model` is the app's one [`ClipboardModel`]; `close` closes the window it is shown in (after an
/// entry was chosen); `debug` logs the island's scroll events.
pub fn section(
    model: Entity<ClipboardModel>,
    dispatch: Dispatch,
    close: CloseSection,
    presentation: Presentation,
    debug: Option<DebugLog>,
    window: &mut Window,
    cx: &mut App,
) -> Section {
    if presentation == Presentation::Island {
        return cards::island_section(model, dispatch, close, debug, window, cx);
    }
    let wide = presentation == Presentation::Window;
    let view = cx.new(|cx| ClipboardSection::new(model, dispatch, close, wide, window, cx));
    let height_view = view.clone();
    let focus_view = view.clone();
    Section {
        id: "clipboard",
        title_key: toolcrab_ui::key!("clipboard.section.title"),
        icon: Lucide::Clipboard.into(),
        view: view.into(),
        height: Rc::new(move |cx| section_height(height_view.read(cx).visible_count())),
        focus: Rc::new(move |window, cx| {
            let search = focus_view.read(cx).search.clone();
            search.update(cx, |state, cx| state.focus(window, cx));
        }),
        preferred_width: None,
    }
}

/// The section view: search field and "Clear", then the scrollable rows with a keyboard
/// selection. A new section starts with an empty query and the field focused.
pub struct ClipboardSection {
    model: Entity<ClipboardModel>,
    dispatch: Dispatch,
    close: CloseSection,
    /// The main window: rows have room for the app's name next to its icon.
    wide: bool,
    search: Entity<InputState>,
    /// The search field's placeholder as last set, set again when the language changes.
    placeholder: String,
    query: String,
    selection: Selection,
    /// The selected row, as of the last change of the rows or the selection.
    selected: Option<usize>,
    /// The rows that match the query: indexes into the model's entries, made again when the
    /// model or the query changes.
    shown: Vec<usize>,
    rows: Rows<String>,
    /// Likely passwords whose text this window shows (in memory, until it closes).
    revealed: BTreeSet<String>,
    /// Whether the files the Open buttons point at are there.
    files: FileChecks,
    /// The row under the pointer, which privacy mode shows.
    hovered: Option<String>,
    clear: Entity<ClearButton>,
    _subscriptions: Vec<Subscription>,
}

impl ClipboardSection {
    pub fn new(
        model: Entity<ClipboardModel>,
        dispatch: Dispatch,
        close: CloseSection,
        wide: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let placeholder = t!("clipboard.section.search");
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder.clone()));
        search.update(cx, |state, cx| state.focus(window, cx));
        let subscriptions = vec![
            cx.observe(&model, |this, _, cx| {
                this.refresh(cx);
                cx.notify();
            }),
            cx.subscribe(&search, |this, search, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.query = search.read(cx).value().to_string();
                    this.selection.reset();
                    this.refresh(cx);
                    this.rows.to_top();
                    cx.notify();
                }
            }),
        ];
        let clear = cx.new(|cx| ClearButton::new(model.clone(), dispatch.clone(), cx));
        let mut section = Self {
            model,
            dispatch,
            close,
            wide,
            search,
            placeholder,
            query: String::new(),
            selection: Selection::default(),
            selected: None,
            shown: Vec::new(),
            rows: Rows::new(px(tokens::ROW_HEIGHT + tokens::ROW_GAP)),
            revealed: BTreeSet::new(),
            files: FileChecks::default(),
            hovered: None,
            clear,
            _subscriptions: subscriptions,
        };
        section.refresh(cx);
        section
    }

    /// How many rows are visible with the current query.
    pub fn visible_count(&self) -> usize {
        self.shown.len()
    }

    /// Makes the shown rows again from the model and the query, and fits the selection and the
    /// hovered row to them.
    ///
    /// Decision record: `docs/adr/0057-gpui-and-toolkit-workarounds.md`.
    fn refresh(&mut self, cx: &App) {
        let entries = &self.model.read(cx).entries;
        self.shown = shown_entries(entries, &self.query);
        let ids: Vec<&str> = self
            .shown
            .iter()
            .map(|&index| entries[index].id.as_str())
            .collect();
        self.selected = self.selection.sync(&ids);
        if let Some(hovered) = &self.hovered
            && !ids.contains(&hovered.as_str())
        {
            self.hovered = None;
        }
        self.rows
            .sync(ids.into_iter().map(str::to_string).collect());
    }

    fn shown_entry<'a>(&self, ix: usize, cx: &'a App) -> Option<&'a Entry> {
        let index = *self.shown.get(ix)?;
        self.model.read(cx).entries.get(index)
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let entries = &self.model.read(cx).entries;
        let ids: Vec<&str> = self
            .shown
            .iter()
            .filter_map(|&index| entries.get(index))
            .map(|entry| entry.id.as_str())
            .collect();
        self.selected = self.selection.move_by(delta, &ids);
        if let Some(index) = self.selected {
            self.rows.reveal(index);
        }
        cx.notify();
    }

    fn selected<'a>(&self, cx: &'a App) -> Option<&'a Entry> {
        self.shown_entry(self.selected?, cx)
    }

    fn select_previous(&mut self, _: &SelectPrevious, _: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(-1, cx);
    }

    fn select_next(&mut self, _: &SelectNext, _: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(1, cx);
    }

    fn copy_selected(&mut self, _: &CopySelected, _: &mut Window, cx: &mut Context<Self>) {
        self.choose_selected(false, cx);
    }

    fn copy_selected_plain(
        &mut self,
        _: &CopySelectedPlain,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.choose_selected(true, cx);
    }

    fn choose_selected(&mut self, plain: bool, cx: &mut Context<Self>) {
        if let Some(id) = self.selected(cx).map(|entry| entry.id.clone()) {
            let choice = Choice::new(&id, plain);
            choose(&self.model, &self.dispatch, !self.wide, choice, cx);
        }
    }

    fn copy_nth(&mut self, action: &CopyNth, _: &mut Window, cx: &mut Context<Self>) {
        let id = action
            .n
            .checked_sub(1)
            .and_then(|ix| self.shown_entry(ix, cx))
            .map(|entry| entry.id.clone());
        if let Some(id) = id {
            let choice = Choice::new(&id, action.plain);
            choose(&self.model, &self.dispatch, !self.wide, choice, cx);
        }
    }

    fn delete_selected(&mut self, _: &DeleteSelected, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.selected(cx).map(|entry| entry.id.clone()) {
            (self.dispatch)(command(crate::DELETE, &id), cx);
        }
    }

    fn toggle_pin_selected(
        &mut self,
        _: &TogglePinSelected,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((id, pinned)) = self
            .selected(cx)
            .map(|entry| (entry.id.clone(), entry.pinned))
        {
            let name = if pinned { crate::UNPIN } else { crate::PIN };
            (self.dispatch)(command(name, &id), cx);
        }
    }

    /// Decision record: `docs/adr/0057-gpui-and-toolkit-workarounds.md`.
    fn dismiss(&mut self, _: &Dismiss, window: &mut Window, cx: &mut Context<Self>) {
        if self.query.is_empty() {
            (self.close)(window, cx);
            return;
        }
        self.search
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.query.clear();
        self.selection.reset();
        self.refresh(cx);
        self.rows.to_top();
        cx.notify();
    }
}

/// Looks at whether `paths` are there off the main thread, records each answer in the view's
/// [`FileChecks`] (`checks`) and draws the view again when the answer changed.
fn look_at_files<V: 'static>(
    paths: Vec<PathBuf>,
    checks: fn(&mut V) -> &mut FileChecks,
    cx: &mut Context<V>,
) {
    for path in paths {
        let found = file_look::look(path.clone());
        cx.spawn(async move |this, cx| {
            let Ok(found) = found.await else { return };
            let _ = this.update(cx, |view, cx| {
                if checks(view).found(path, found.is_some(), Instant::now()) {
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

/// Opens an entry's file in its default app, or shows several files in the file manager. On a
/// thread of its own: the system may take seconds to answer.
///
/// Decision record: `docs/adr/0053-clipboard-log-privacy.md`.
fn open_entry(target: &OpenTarget) {
    let target = target.clone();
    let started = std::thread::Builder::new()
        .name("clipboard-open".into())
        .spawn(move || {
            let result = match &target {
                OpenTarget::Open(path) => toolcrab_platform::open_file(path),
                OpenTarget::Reveal(paths) => toolcrab_platform::reveal_files(paths),
            };
            if result.is_err() {
                log::error!("cannot open the entry");
            }
        });
    if let Err(error) = started {
        log::error!("cannot open the entry: {}", error.kind());
    }
}

/// Which entry to choose, and whether without its formatting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Choice<'a> {
    pub id: &'a str,
    pub plain: bool,
}

impl<'a> Choice<'a> {
    pub fn new(id: &'a str, plain: bool) -> Self {
        Self { id, plain }
    }

    /// The `clipboard.copy` command for this choice.
    pub fn command(&self) -> Command {
        Command::new(
            crate::COPY,
            json!({ "entry": self.id, "plain": self.plain }),
        )
    }
}

/// `closes`: the surface closes (the popover, the island: `dispatch` closes it after the copy),
/// which hands the focus back to the app the user worked in; the main window stays.
fn choose(
    model: &Entity<ClipboardModel>,
    dispatch: &Dispatch,
    closes: bool,
    choice: Choice<'_>,
    cx: &mut App,
) {
    let paste = model.read(cx).pastes();
    let handle = model.read(cx).handle.clone();
    let pasteboard = toolcrab_platform::system_pasteboard().ok();
    let before = pasteboard
        .as_ref()
        .map(|pasteboard| pasteboard.change_count());
    if !dispatch(choice.command(), cx) {
        return;
    }
    let (true, Some(pasteboard), Some(before)) = (paste, pasteboard, before) else {
        return;
    };
    paste_after_close(
        pasteboard,
        before,
        closes,
        move |error| handle.paste_failed(error),
        cx,
    );
}

/// The indexes of the `entries` that match `query`, in display order.
fn shown_entries(entries: &[Entry], query: &str) -> Vec<usize> {
    let matches = matches_shown(query);
    entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| matches(entry))
        .map(|(index, _)| index)
        .collect()
}

fn command(name: &str, id: &str) -> Command {
    Command::new(name, json!({ "entry": id }))
}

/// Sets the search field's placeholder to `t!("clipboard.section.search")` when it differs from
/// `shown` (the language changed), and remembers it there.
fn set_placeholder<V>(
    search: &Entity<InputState>,
    shown: &mut String,
    window: &mut Window,
    cx: &mut Context<V>,
) {
    let placeholder = t!("clipboard.section.search");
    if placeholder != *shown {
        *shown = placeholder.clone();
        search.update(cx, |input, cx| {
            input.set_placeholder(placeholder, window, cx)
        });
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_secs())
}

impl Render for ClipboardSection {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        set_placeholder(&self.search, &mut self.placeholder, window, cx);
        let header = h_flex()
            .h(px(tokens::SEARCH_HEIGHT))
            .gap(px(tokens::GAP))
            .items_center()
            .child(self.clear.clone())
            .child(div().flex_1().child(Input::new(&self.search).small()))
            .child(privacy_button(&self.model, "clipboard-privacy", cx));

        let empty_text = if self.model.read(cx).entries.is_empty() {
            Some(t!("clipboard.section.empty"))
        } else if self.shown.is_empty() {
            Some(t!("clipboard.section.no_matches"))
        } else {
            None
        };
        let body = match empty_text {
            Some(text) => div()
                .h(px(tokens::EMPTY_STATE_HEIGHT))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(tokens::TEXT_BODY))
                .text_color(cx.theme().muted_foreground)
                .child(text)
                .into_any_element(),
            None => self
                .rows
                .list(cx.processor(|this, ix, _, cx| this.render_entry(ix, cx)))
                .flex_1()
                .min_h_0()
                .into_any_element(),
        };

        v_flex()
            .key_context(CONTEXT)
            .on_action(cx.listener(Self::select_previous))
            .on_action(cx.listener(Self::select_next))
            .on_action(cx.listener(Self::copy_selected))
            .on_action(cx.listener(Self::copy_selected_plain))
            .on_action(cx.listener(Self::copy_nth))
            .on_action(cx.listener(Self::delete_selected))
            .on_action(cx.listener(Self::toggle_pin_selected))
            .on_action(cx.listener(Self::dismiss))
            .size_full()
            .gap(px(tokens::GAP))
            .child(header)
            .children(banner_bar(&self.model, cx))
            .child(body)
    }
}

impl ClipboardSection {
    /// Shown row `ix`, with the gap under it but the last. Starts the looks at the files its
    /// Open button points at, so only rows that are built are looked at.
    fn render_entry(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let looks = self
            .shown_entry(ix, cx)
            .and_then(|entry| open_target(entry, self.model.read(cx).handle.image_path(entry)))
            .map(|target| self.files.to_look_at(&target, Instant::now()))
            .unwrap_or_default();
        look_at_files(looks, |this: &mut Self| &mut this.files, cx);
        let Some(entry) = self.shown_entry(ix, cx) else {
            return div().into_any_element();
        };
        let model = self.model.read(cx);
        let image = model.handle.image_path(entry);
        let open = open_target(entry, image.clone()).map(|target| {
            let missing = self.files.missing(&target);
            (target, missing)
        });
        let row = row::row(entry, image, unix_now(), self.revealed.contains(&entry.id));
        let paste = model.pastes();
        let selected = self.selected == Some(ix);
        div()
            .when(ix + 1 < self.shown.len(), |this| {
                this.pb(px(tokens::ROW_GAP))
            })
            .child(self.render_row(row, open, entry, ix, selected, paste, cx))
            .into_any_element()
    }

    /// Decision record: `docs/adr/0054-clipboard-rows-and-cards.md`.
    /// Decision record: `docs/adr/0057-gpui-and-toolkit-workarounds.md`.
    #[expect(
        clippy::too_many_arguments,
        reason = "the list has already worked out the row, its open target and its state, and passes them as plain values to this one call"
    )]
    fn render_row(
        &self,
        row: Row,
        open: Option<(OpenTarget, bool)>,
        entry: &Entry,
        index: usize,
        selected: bool,
        paste: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let hover = theme.list_hover;
        let muted = theme.muted_foreground;
        let link = theme.link;
        let selected_bg = theme.accent;
        let number_hint =
            (index < 9).then(|| toolcrab_ui::i18n::primary_shortcut(&(index + 1).to_string()));

        let warning = theme.warning;
        let likely = entry.is_likely_secret();
        let privacy = self.model.read(cx).privacy();
        let hovered = self.hovered.as_deref() == Some(row.id.as_str());
        let look = content_look(privacy, hovered, likely, !row.masked);
        let masked = look == ContentLook::Masked;
        let bar_color = theme.muted_foreground.opacity(0.35);
        let content = match row.content {
            RowContent::Image { size, .. } if look == ContentLook::Hidden => h_flex()
                .gap_2()
                .items_center()
                .child(
                    div()
                        .size(px(tokens::ICON_BUTTON))
                        .flex_none()
                        .rounded_sm()
                        .bg(bar_color),
                )
                .child(
                    div()
                        .text_color(muted)
                        .child(size.unwrap_or_else(|| t!("clipboard.entry.image"))),
                )
                .into_any_element(),
            content if look == ContentLook::Hidden => h_flex()
                .w_full()
                .gap_1()
                .items_center()
                .when(matches!(content, RowContent::Files(_)), |this| {
                    this.child("📄")
                })
                .child(
                    div().flex_1().children(
                        placeholder_bars(&entry.kind, 1)
                            .into_iter()
                            .map(|width| placeholder_bar(width, bar_color)),
                    ),
                )
                .into_any_element(),
            RowContent::Text(text) | RowContent::Link(text) if masked => h_flex()
                .gap_1()
                .items_center()
                .child(Icon::from(Lucide::Lock).small().text_color(warning))
                .child(div().truncate().text_color(muted).child(text))
                .into_any_element(),
            RowContent::Text(text) => div().truncate().child(text).into_any_element(),
            RowContent::Link(url) => div()
                .truncate()
                .text_color(link)
                .underline()
                .child(url)
                .into_any_element(),
            RowContent::Files(names) => div()
                .truncate()
                .child(format!("📄 {names}"))
                .into_any_element(),
            RowContent::Image { path, size } => h_flex()
                .gap_2()
                .items_center()
                .when_some(path, |this, path| {
                    this.child(
                        img(path)
                            .size(px(tokens::ICON_BUTTON))
                            .rounded_sm()
                            .object_fit(ObjectFit::Contain),
                    )
                })
                .child(
                    div()
                        .text_color(muted)
                        .child(size.unwrap_or_else(|| t!("clipboard.entry.image"))),
                )
                .into_any_element(),
        };

        let id = row.id.clone();
        let model = self.model.clone();
        let copy = self.dispatch.clone();
        let closes = !self.wide;
        let pin = self.dispatch.clone();
        let delete = self.dispatch.clone();
        let pinned = row.pinned;
        let (pin_command, pin_icon) = if pinned {
            (crate::UNPIN, IconName::StarFill)
        } else {
            (crate::PIN, IconName::Star)
        };
        let pin_id = id.clone();
        let delete_id = id.clone();
        let open_id = id.clone();
        let hover_id = id.clone();
        let open_close = self.close.clone();
        let group = SharedString::from(format!("row-{id}"));
        let look = entry_look(&self.model, entry, cx);
        let badge = app_badge(
            look,
            14.0,
            self.wide,
            SharedString::from(format!("app-{id}")),
            muted,
        );
        let selection = row
            .selection
            .then(|| selection_mark(SharedString::from(format!("selected-{id}")), muted));
        let actions = self.model.read(cx).actions(entry);
        let never = rule_button(
            &self.model,
            entry,
            AppRule::Never,
            actions.never_save,
            SharedString::from(format!("never-{id}")),
            cx,
        );
        let age = self
            .model
            .read(cx)
            .deletes_in(entry, unix_now())
            .unwrap_or(row.age);
        let label = (likely && self.wide).then(|| likely_label(warning));
        let likely_buttons = likely.then(|| {
            let reveal_id = row.id.clone();
            let revealed = !row.masked;
            let reveal = reveal_button(
                SharedString::from(format!("reveal-{id}")),
                revealed,
                cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    if !this.revealed.remove(&reveal_id) {
                        this.revealed.insert(reveal_id.clone());
                    }
                    cx.notify();
                }),
            );
            let mut buttons = vec![reveal];
            buttons.extend(likely_buttons(
                &self.model,
                &self.dispatch,
                entry,
                actions,
                "row-",
                cx,
            ));
            buttons
        });
        let quiet = |group: SharedString, keep_visible: bool| {
            div()
                .when(!keep_visible, |this| this.opacity(0.45))
                .group_hover(group, |style| style.opacity(1.0))
        };

        let row_tip = move |window: &mut Window, cx: &mut App| {
            Tooltip::new(toolcrab_ui::tooltip::text(row_tooltip(paste))).build(window, cx)
        };
        let info = h_flex()
            .id(SharedString::from(format!("info-{id}")))
            .debug_selector(|| format!("info-{id}"))
            .flex_1()
            .min_w_0()
            .gap_1()
            .items_center()
            .tooltip(row_tip)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(tokens::TEXT_BODY))
                    .child(content),
            )
            .children(label)
            .children(selection)
            .children(badge)
            .child(
                div()
                    .flex_none()
                    .text_size(px(tokens::TEXT_SMALL))
                    .text_color(muted)
                    .whitespace_nowrap()
                    .child(age),
            );
        let hint = div()
            .id(SharedString::from(format!("hint-{id}")))
            .flex_none()
            .min_w(px(tokens::ICON_BUTTON))
            .whitespace_nowrap()
            .text_size(px(tokens::TEXT_SMALL))
            .text_color(muted)
            .tooltip(row_tip)
            .when(number_hint.is_none(), |this| this.invisible())
            .child(number_hint.unwrap_or_else(|| toolcrab_ui::i18n::primary_shortcut("9")));

        let line = h_flex()
            .id(group.clone())
            .group(group.clone())
            .h(px(tokens::ROW_HEIGHT))
            .flex_none()
            .gap_1()
            .px_2()
            .rounded(px(tokens::RADIUS_CONTROL))
            .items_center()
            .cursor_pointer()
            .when(likely, |this| this.border_l_2().border_color(warning))
            .when(selected, |this| this.bg(selected_bg))
            .hover(move |style| style.bg(hover))
            .on_hover(cx.listener(move |this, entered: &bool, _, cx| {
                let next = hover_change(this.hovered.clone(), &hover_id, *entered);
                if next != this.hovered {
                    this.hovered = next;
                    cx.notify();
                }
            }))
            .on_first_click(move |event, _, cx| {
                let choice = Choice::new(&id, event.modifiers().shift);
                choose(&model, &copy, closes, choice, cx);
            })
            .child(info);
        if let Some(mut buttons) = likely_buttons {
            let delete = buttons.pop();
            return line
                .children(
                    buttons
                        .into_iter()
                        .map(|button| quiet(group.clone(), selected).child(button)),
                )
                .child(hint)
                .child(div().flex_none().w(px(tokens::ICON_BUTTON)))
                .children(delete.map(|button| quiet(group.clone(), selected).child(button)));
        }
        line.children(
            shows_plain_button(row.rich)
                .then(|| {
                    let model = self.model.clone();
                    let copy = self.dispatch.clone();
                    let plain_id = row.id.clone();
                    icon_button(
                        SharedString::from(format!("plain-{plain_id}")),
                        Lucide::RemoveFormatting,
                        plain_tooltip(paste),
                    )
                    .debug_selector({
                        let selector = format!("plain-{plain_id}");
                        move || selector
                    })
                    .on_first_click(row_click(move |cx| {
                        let choice = Choice::new(&plain_id, true);
                        choose(&model, &copy, closes, choice, cx);
                    }))
                })
                .map(|button| quiet(group.clone(), selected).child(button)),
        )
        .children(
            open.map(|(target, missing)| {
                icon_button(
                    SharedString::from(format!("open-{open_id}")),
                    Lucide::ExternalLink,
                    open_tooltip(missing),
                )
                .disabled(missing)
                .debug_selector(move || format!("open-{open_id}"))
                .on_first_click(move |_, window, cx| {
                    cx.stop_propagation();
                    open_entry(&target);
                    open_close(window, cx);
                })
            })
            .map(|button| quiet(group.clone(), selected).child(button)),
        )
        .children(never.map(|button| quiet(group.clone(), selected).child(button)))
        .child(hint)
        .child(
            quiet(group.clone(), pinned || selected).child(
                icon_button(
                    SharedString::from(format!("pin-{pin_id}")),
                    pin_icon,
                    pin_tooltip(pinned),
                )
                .debug_selector({
                    let selector = format!("pin-{pin_id}");
                    move || selector
                })
                .on_first_click(row_click(move |cx| {
                    pin(command(pin_command, &pin_id), cx);
                })),
            ),
        )
        .child(
            quiet(group, selected).child(
                icon_button(
                    SharedString::from(format!("delete-{delete_id}")),
                    IconName::Close,
                    delete_tooltip(&self.model, cx),
                )
                .debug_selector({
                    let selector = format!("delete-{delete_id}");
                    move || selector
                })
                .on_first_click(delete_click(delete, delete_id)),
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    use gpui::{
        Action, KeyContext, Keymap, Keystroke, MouseButton, MouseDownEvent, MouseUpEvent, Pixels,
        Point, TestAppContext, VisualTestContext,
    };
    use gpui_component::input::{DeleteToBeginningOfLine, Enter, Escape, MoveDown, MoveUp};

    /// gpui-component's search-field bindings first (as `gpui_component::init` adds them),
    /// then ours, then the winner for `keys` with focus at `stack`.
    fn winner(keys: &'static str, stack: &[&str]) -> String {
        let mut bindings = vec![
            KeyBinding::new("up", MoveUp, Some("Input")),
            KeyBinding::new("down", MoveDown, Some("Input")),
            KeyBinding::new(
                "enter",
                Enter {
                    secondary: false,
                    shift: false,
                },
                Some("Input"),
            ),
            KeyBinding::new("escape", Escape, Some("Input")),
            KeyBinding::new(
                toolcrab_ui::primary!("backspace"),
                DeleteToBeginningOfLine,
                Some("Input"),
            ),
        ];
        bindings.extend(key_bindings());
        let keymap = Keymap::new(bindings);
        let stack: Vec<KeyContext> = stack
            .iter()
            .map(|c| KeyContext::parse(c).unwrap())
            .collect();
        let (found, _) = keymap.bindings_for_input(&[Keystroke::parse(keys).unwrap()], &stack);
        found
            .first()
            .map(|binding| binding.action().name().to_string())
            .unwrap_or_default()
    }

    #[test]
    fn section_keys_win_over_the_search_field() {
        let in_field = ["ClipboardSection", "Input"];
        for (keys, action) in [
            ("up", SelectPrevious.name()),
            ("down", SelectNext.name()),
            ("enter", CopySelected.name()),
            ("escape", Dismiss.name()),
            (toolcrab_ui::primary!("backspace"), DeleteSelected.name()),
            (toolcrab_ui::primary!("p"), TogglePinSelected.name()),
            ("shift-enter", CopySelectedPlain.name()),
            (
                toolcrab_ui::primary!("1"),
                CopyNth { n: 1, plain: false }.name(),
            ),
            (
                toolcrab_ui::primary!("9"),
                CopyNth { n: 9, plain: false }.name(),
            ),
            (
                toolcrab_ui::primary!("shift-1"),
                CopyNth { n: 1, plain: true }.name(),
            ),
        ] {
            assert_eq!(winner(keys, &in_field), action, "{keys}");
        }
    }

    #[test]
    fn section_keys_work_without_the_field_focused() {
        assert_eq!(winner("down", &["ClipboardSection"]), SelectNext.name());
        assert_eq!(winner("escape", &["ClipboardSection"]), Dismiss.name());
    }

    #[test]
    fn a_search_field_elsewhere_keeps_its_own_keys() {
        assert_eq!(winner("up", &["Settings", "Input"]), MoveUp.name());
        assert_eq!(winner("escape", &["Input"]), Escape.name());
    }

    #[test]
    fn cmd_zero_and_plain_digits_are_not_bound() {
        assert_eq!(
            winner(toolcrab_ui::primary!("0"), &["ClipboardSection", "Input"]),
            ""
        );
        assert_eq!(winner("1", &["ClipboardSection", "Input"]), "");
    }

    #[test]
    fn copy_nth_binds_the_right_number() {
        let mut bindings = key_bindings();
        bindings.retain(|binding| binding.action().name() == CopyNth { n: 1, plain: false }.name());
        let numbers: Vec<usize> = bindings
            .iter()
            .take(9)
            .map(|binding| {
                binding
                    .action()
                    .as_any()
                    .downcast_ref::<CopyNth>()
                    .unwrap()
                    .n
            })
            .collect();
        assert_eq!(numbers, (1..=9).collect::<Vec<_>>());
    }

    /// The action `keys` triggers at `stack`, as a `CopyNth` (n, plain), if it is one.
    fn nth_for(keys: &'static str, stack: &[&str]) -> Option<(usize, bool)> {
        let mut bindings = key_bindings();
        bindings.insert(
            0,
            KeyBinding::new(
                "enter",
                Enter {
                    secondary: false,
                    shift: true,
                },
                Some("Input"),
            ),
        );
        let keymap = Keymap::new(bindings);
        let stack: Vec<KeyContext> = stack
            .iter()
            .map(|c| KeyContext::parse(c).unwrap())
            .collect();
        let (found, _) = keymap.bindings_for_input(&[Keystroke::parse(keys).unwrap()], &stack);
        let action = found.first()?.action().boxed_clone();
        let nth = action.as_any().downcast_ref::<CopyNth>()?;
        Some((nth.n, nth.plain))
    }

    #[test]
    fn shift_chooses_without_formatting_in_the_popover_and_the_cards() {
        for stack in [
            &["ClipboardSection", "Input"][..],
            &["ClipboardSection"][..],
            &["ClipboardCards", "Input"][..],
            &["ClipboardCards"][..],
        ] {
            assert_eq!(
                nth_for(toolcrab_ui::primary!("1"), stack),
                Some((1, false)),
                "{stack:?}"
            );
            assert_eq!(
                nth_for(toolcrab_ui::primary!("shift-1"), stack),
                Some((1, true)),
                "{stack:?}"
            );
            assert_eq!(
                nth_for(toolcrab_ui::primary!("shift-9"), stack),
                Some((9, true)),
                "{stack:?}"
            );
            assert_eq!(
                nth_for(toolcrab_ui::primary!("shift-0"), stack),
                None,
                "{stack:?}"
            );
            assert_eq!(
                winner("shift-enter", stack),
                CopySelectedPlain.name(),
                "{stack:?}"
            );
            assert_eq!(winner("enter", stack), CopySelected.name(), "{stack:?}");
        }
    }

    #[test]
    fn a_choice_asks_for_the_plain_copy_only_when_plain() {
        let normal = Choice::new("abc", false).command();
        assert_eq!(normal.name, crate::COPY);
        assert_eq!(normal.args, json!({ "entry": "abc", "plain": false }));
        assert_eq!(
            Choice::new("abc", true).command().args,
            json!({ "entry": "abc", "plain": true })
        );
        let spec = crate::commands::specs()
            .into_iter()
            .find(|spec| spec.name == crate::COPY)
            .unwrap();
        assert!(toolcrab_core::validate_args(&spec, &normal.args).is_ok());
    }

    #[test]
    fn clear_is_possible_only_with_an_unpinned_entry_or_a_damaged_file() {
        let entry = |id: &str, pinned: bool| Entry {
            id: id.into(),
            kind: crate::service::EntryKind::Text { text: "x".into() },
            created_at: 0,
            pinned,
            source_app: None,
            rich: None,
            secret: None,
            origin: None,
        };
        let pins = [entry("a", true), entry("b", true)];
        assert!(!can_clear(&[], 0), "nothing copied");
        assert!(!can_clear(&pins, 0), "only pins");
        assert!(can_clear(&[entry("a", true), entry("b", false)], 0));
        assert!(can_clear(&[entry("a", false)], 0));
        for damaged in [1, 2] {
            assert!(can_clear(&[], damaged), "only {damaged} damaged");
            assert!(can_clear(&pins, damaged), "pins and {damaged} damaged");
            assert!(can_clear(&[entry("a", false)], damaged));
        }
    }

    #[test]
    fn the_privacy_quick_item_names_its_state_and_belongs_to_the_clipboard() {
        assert_eq!(privacy_quick_tooltip(true), "Privacy mode: on");
        assert_eq!(privacy_quick_tooltip(false), "Privacy mode: off");
        assert_eq!(PRIVACY_QUICK_ID.split('.').next(), Some("clipboard"));
    }

    #[test]
    fn pin_tooltip_names_the_action_for_each_state() {
        assert_eq!(pin_tooltip(false), "Pin (⌘P)");
        assert_eq!(pin_tooltip(true), "Unpin (⌘P)");
        assert_eq!(t!("clipboard.entry.delete"), "Delete (⌘⌫)");
    }

    pub(super) fn text_entry(
        id: &str,
        text: &str,
        secret: Option<crate::service::SecretMark>,
    ) -> Entry {
        Entry {
            id: id.into(),
            kind: crate::service::EntryKind::Text { text: text.into() },
            created_at: 1,
            pinned: false,
            source_app: None,
            rich: None,
            secret,
            origin: None,
        }
    }

    /// The press and the release number `click_count` of a row of clicks, at `position`.
    pub(super) fn click_at(
        position: Point<Pixels>,
        click_count: usize,
        cx: &mut VisualTestContext,
    ) {
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position,
            click_count,
            ..Default::default()
        });
        cx.simulate_event(MouseUpEvent {
            button: MouseButton::Left,
            position,
            click_count,
            ..Default::default()
        });
        cx.run_until_parked();
    }

    /// Double-clicks Delete of the first of three entries, `likely` passwords or not, in the
    /// section of `presentation`: it deletes that one alone and chooses none, though the next
    /// one's Delete, `prefix` and its id, lies there then; a click of its own deletes the next.
    fn double_click_deletes_one(
        presentation: Presentation,
        likely: bool,
        prefix: &str,
        cx: &mut TestAppContext,
    ) {
        let sent: Rc<RefCell<Vec<(String, String)>>> = Rc::default();
        let secret = likely.then_some(crate::service::SecretMark::Likely);
        let model = cx.update(|cx| {
            gpui_component::init(cx);
            let handle = crate::ClipboardFeature::default().clipboard_handle();
            let model = ClipboardModel::new(handle, cx);
            model.update(cx, |model, _| {
                model.entries = ["a", "b", "c"].map(|id| text_entry(id, id, secret)).into();
            });
            model
        });
        let (log, history) = (sent.clone(), model.clone());
        let dispatch: Dispatch = Rc::new(move |command, cx| {
            let id = command.args["entry"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            if command.name == crate::DELETE {
                history.update(cx, |model, cx| {
                    model.entries.retain(|entry| entry.id != id);
                    cx.notify();
                });
            }
            log.borrow_mut().push((command.name, id));
            false
        });
        let (_, cx) = cx.add_window_view(|window, cx| {
            let close: CloseSection = Rc::new(|_, _| {});
            Shown(section(model, dispatch, close, presentation, None, window, cx).view)
        });
        cx.run_until_parked();
        let delete = |id: &str, cx: &mut VisualTestContext| {
            let selector: &'static str = format!("{prefix}{id}").leak();
            cx.debug_bounds(selector).expect(selector)
        };
        let deleted = |id: &str| (crate::DELETE.to_string(), id.to_string());
        let position = delete("a", cx).center();
        for click_count in [1, 2, 3] {
            click_at(position, click_count, cx);
            assert_eq!(*sent.borrow(), [deleted("a")], "{prefix} {click_count}");
            assert!(delete("b", cx).contains(&position), "the next one's button");
        }
        click_at(position, 1, cx);
        assert_eq!(*sent.borrow(), [deleted("a"), deleted("b")], "{prefix}");
    }

    struct Shown(gpui::AnyView);

    impl Render for Shown {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.0.clone())
        }
    }

    /// Clicks `button` (a prefix) of the entry `b`, the second of nine likely passwords of
    /// three apps, three times in a row, in the section of `presentation`; gives the entries left
    /// that still are likely passwords, the apps that got a rule, and the commands sent.
    fn clicked_in_a_row(
        presentation: Presentation,
        button: &str,
        cx: &mut TestAppContext,
    ) -> (Vec<String>, usize, Vec<String>) {
        let dir = crate::test_dir("clipboard-row-clicks");
        let handle = crate::ClipboardFeature::default().clipboard_handle();
        let entries = ["a", "b", "c", "a1", "b1", "c1", "a2", "b2", "c2"].map(|id| Entry {
            source_app: Some(format!("com.{}", &id[..1]).as_str().into()),
            ..text_entry(id, id, Some(crate::service::SecretMark::Likely))
        });
        handle.shared.load(dir.path(), entries.into());
        handle.set_secret_settings(crate::service::SecretSettings {
            mode: PasswordMode::Expire,
            signal: false,
        });
        let model = cx.update(|cx| {
            gpui_component::init(cx);
            ClipboardModel::new(handle.clone(), cx)
        });
        let sent: Rc<RefCell<Vec<String>>> = Rc::default();
        let log = sent.clone();
        let dispatch: Dispatch = Rc::new(move |command, _| {
            log.borrow_mut().push(command.name);
            false
        });
        let (_, cx) = cx.add_window_view(|window, cx| {
            let close: CloseSection = Rc::new(|_, _| {});
            Shown(section(model, dispatch, close, presentation, None, window, cx).view)
        });
        cx.run_until_parked();
        let selector: &'static str = format!("{button}b").leak();
        let position = cx.debug_bounds(selector).expect(selector).center();
        for click_count in [1, 2, 3] {
            click_at(position, click_count, cx);
        }
        let likely = handle.entries().into_iter().filter(Entry::is_likely_secret);
        let sent = sent.borrow().clone();
        (
            likely.map(|entry| entry.id).collect(),
            handle.app_rules().len(),
            sent,
        )
    }

    #[gpui::test]
    fn a_double_click_on_a_passwords_button_acts_on_one_entry_and_chooses_none(
        cx: &mut TestAppContext,
    ) {
        for (presentation, prefix) in [
            (Presentation::Window, "row-"),
            (Presentation::Island, "card-"),
        ] {
            for (button, rules) in [("keep-", 0), ("passwords-", 1), ("never-", 1)] {
                let button = format!("{prefix}{button}");
                let (likely, ruled, sent) = clicked_in_a_row(presentation, &button, cx);
                let left = ["a", "c", "a1", "b1", "c1", "a2", "b2", "c2"];
                assert_eq!(likely, left, "{button}");
                assert_eq!(ruled, rules, "{button}");
                assert!(sent.is_empty(), "{button}: {sent:?}");
            }
        }
    }

    #[gpui::test]
    fn a_double_click_on_a_row_or_its_pin_takes_one_entry(cx: &mut TestAppContext) {
        for (button, presentation, expected) in [
            ("pin-", Presentation::Window, crate::PIN),
            ("card-pin-", Presentation::Island, crate::PIN),
            ("info-", Presentation::Window, crate::COPY),
            ("card-info-", Presentation::Island, crate::COPY),
            ("plain-", Presentation::Window, crate::COPY),
            ("card-plain-", Presentation::Island, crate::COPY),
        ] {
            let sent: Rc<RefCell<Vec<(String, String)>>> = Rc::default();
            let model = cx.update(|cx| {
                gpui_component::init(cx);
                let handle = crate::ClipboardFeature::default().clipboard_handle();
                let model = ClipboardModel::new(handle, cx);
                model.update(cx, |model, _| {
                    model.entries = ["a", "b", "c"]
                        .map(|id| Entry {
                            rich: button.contains("plain").then(|| crate::service::RichFiles {
                                rtf: Some(format!("{id}.rtf")),
                                html: None,
                            }),
                            ..text_entry(id, id, None)
                        })
                        .into();
                });
                model
            });
            let (log, history) = (sent.clone(), model.clone());
            let dispatch: Dispatch = Rc::new(move |command, cx| {
                let id = command.args["entry"].as_str().unwrap().to_string();
                history.update(cx, |model, cx| {
                    model.entries.sort_by_key(|entry| entry.id != id);
                    cx.notify();
                });
                log.borrow_mut().push((command.name, id));
                false
            });
            let (_, cx) = cx.add_window_view(|window, cx| {
                let close: CloseSection = Rc::new(|_, _| {});
                Shown(section(model, dispatch, close, presentation, None, window, cx).view)
            });
            cx.run_until_parked();
            let selector: &'static str = format!("{button}c").leak();
            let position = cx.debug_bounds(selector).expect(selector).center();
            for click_count in [1, 2, 3] {
                click_at(position, click_count, cx);
                let once = (expected.to_string(), "c".to_string());
                assert_eq!(*sent.borrow(), [once], "{button} {click_count}");
            }
            click_at(position, 1, cx);
            let last = sent.borrow().last().cloned().unwrap();
            assert_eq!(last, (expected.to_string(), "b".to_string()), "{button}");
        }
    }

    #[gpui::test]
    fn a_double_click_on_delete_deletes_one_row_and_chooses_none(cx: &mut TestAppContext) {
        double_click_deletes_one(Presentation::Window, false, "delete-", cx);
        double_click_deletes_one(Presentation::Window, true, "row-delete-", cx);
    }

    #[gpui::test]
    fn a_double_click_on_delete_deletes_one_card_and_chooses_none(cx: &mut TestAppContext) {
        double_click_deletes_one(Presentation::Island, false, "card-delete-", cx);
        double_click_deletes_one(Presentation::Island, true, "card-delete-", cx);
    }

    /// A section in a window of its own.
    pub(super) struct Opened {
        pub model: Entity<ClipboardModel>,
        pub view: gpui::AnyView,
        /// The names of the commands it sent.
        pub sent: Rc<RefCell<Vec<String>>>,
        /// How often it asked its window to close.
        closed: Rc<RefCell<usize>>,
    }

    /// The section of `presentation` with `entries`.
    pub(super) fn opened(
        presentation: Presentation,
        entries: Vec<Entry>,
        cx: &mut TestAppContext,
    ) -> (Opened, &mut VisualTestContext) {
        let model = cx.update(|cx| {
            gpui_component::init(cx);
            let handle = crate::ClipboardFeature::default().clipboard_handle();
            let model = ClipboardModel::new(handle, cx);
            model.update(cx, |model, _| model.entries = entries);
            model
        });
        let (sent, closed): (Rc<RefCell<Vec<String>>>, Rc<RefCell<usize>>) = Default::default();
        let (log, closes, history) = (sent.clone(), closed.clone(), model.clone());
        let (shown, cx) = cx.add_window_view(|window, cx| {
            let dispatch: Dispatch = Rc::new(move |command, _| {
                log.borrow_mut().push(command.name);
                false
            });
            let close: CloseSection = Rc::new(move |_, _| *closes.borrow_mut() += 1);
            Shown(section(history, dispatch, close, presentation, None, window, cx).view)
        });
        cx.run_until_parked();
        let view = shown.read_with(cx, |shown, _| shown.0.clone());
        let opened = Opened {
            model,
            view,
            sent,
            closed,
        };
        (opened, cx)
    }

    /// The middle of the element with the debug selector `selector`.
    pub(super) fn middle(selector: &'static str, cx: &mut VisualTestContext) -> Point<Pixels> {
        cx.debug_bounds(selector).expect(selector).center()
    }

    #[gpui::test]
    fn a_double_click_on_the_eye_of_a_row_shows_the_password(cx: &mut TestAppContext) {
        let likely = Some(crate::service::SecretMark::Likely);
        let entries = vec![text_entry("a", "a", likely), text_entry("b", "b", likely)];
        let (opened, cx) = opened(Presentation::Window, entries, cx);
        let list = opened.view.clone().downcast::<ClipboardSection>().unwrap();
        let eye = middle("reveal-a", cx);
        for (click_count, shows) in [(2, false), (1, true), (2, true), (3, true), (1, false)] {
            click_at(eye, click_count, cx);
            let revealed = list.read_with(cx, |list, _| list.revealed.contains("a"));
            assert_eq!(revealed, shows, "click {click_count}");
        }
        assert!(opened.sent.borrow().is_empty(), "the row is not chosen");
    }

    #[gpui::test]
    fn a_double_click_on_privacy_mode_switches_it_once(cx: &mut TestAppContext) {
        for (presentation, button) in [
            (Presentation::Window, "clipboard-privacy"),
            (Presentation::Island, "clipboard-cards-privacy"),
        ] {
            let (opened, cx) = opened(presentation, vec![text_entry("a", "a", None)], cx);
            privacy_changes_once_in_a_row(&opened.model, button, cx);
        }
        let (opened, cx) = opened(Presentation::Window, Vec::new(), cx);
        let model = opened.model.clone();
        let (_, cx) = cx.add_window_view(|_, cx| PrivacyQuickButton::new(model, cx));
        cx.run_until_parked();
        privacy_changes_once_in_a_row(&opened.model, "quick-clipboard-privacy", cx);
    }

    fn privacy_changes_once_in_a_row(
        model: &Entity<ClipboardModel>,
        button: &'static str,
        cx: &mut VisualTestContext,
    ) {
        let at = middle(button, cx);
        let was = model.read_with(cx, |model, _| model.privacy());
        for (click_count, changed) in [(2, false), (1, true), (2, true), (3, true), (1, false)] {
            click_at(at, click_count, cx);
            let now = model.read_with(cx, |model, _| model.privacy());
            assert_eq!(now != was, changed, "{button}, click {click_count}");
        }
    }

    #[gpui::test]
    fn a_slow_double_click_on_clear_all_does_not_clear(cx: &mut TestAppContext) {
        for presentation in [Presentation::Window, Presentation::Island] {
            let (opened, cx) = opened(presentation, vec![text_entry("a", "a", None)], cx);
            let clear = middle("clipboard-clear", cx);
            click_at(clear, 1, cx);
            std::thread::sleep(clear_logic::DOUBLE_CLICK_GUARD);
            for click_count in [2, 3] {
                click_at(clear, click_count, cx);
                assert!(opened.sent.borrow().is_empty(), "click {click_count}");
            }
            click_at(clear, 1, cx);
            assert_eq!(*opened.sent.borrow(), [crate::CLEAR], "a click of its own");
        }
    }

    /// Parking is allowed as a real `file-look` thread wakes the section with its answer.
    #[gpui::test]
    fn a_double_click_on_open_opens_once_and_chooses_nothing(cx: &mut TestAppContext) {
        if !toolcrab_platform::REVEALS_FILES {
            return;
        }
        cx.executor().allow_parking();
        let dir = crate::test_dir("clipboard-open-clicks");
        for (presentation, button) in [
            (Presentation::Window, "open-a"),
            (Presentation::Island, "card-open-a"),
        ] {
            let file = dir.join(button);
            std::fs::write(&file, "x").unwrap();
            let entry = Entry {
                kind: crate::service::EntryKind::Files {
                    paths: vec![file.clone()],
                },
                ..text_entry("a", "a", None)
            };
            let (opened, cx) = opened(presentation, vec![entry], cx);
            let looked = futures::executor::block_on(file_look::look(file.clone()));
            assert!(looked.unwrap().is_some(), "the button knows the file");
            cx.run_until_parked();
            let open = middle(button, cx);
            std::fs::remove_file(&file).unwrap();
            for (click_count, closed) in [(2, 0), (1, 1), (2, 1), (3, 1)] {
                click_at(open, click_count, cx);
                assert_eq!(*opened.closed.borrow(), closed, "{button} {click_count}");
            }
            assert!(opened.sent.borrow().is_empty(), "{button}");
        }
    }

    #[test]
    fn shown_entries_keep_the_order_and_skip_what_does_not_match() {
        use crate::service::SecretMark::Likely;
        assert!(shown_entries(&[], "").is_empty());
        assert!(shown_entries(&[], "x").is_empty());
        let entries = [
            text_entry("a", "Apple pie", None),
            text_entry("b", "banana", None),
            text_entry("c", "apple sauce", Some(Likely)),
            text_entry("d", "APPLE", None),
        ];
        assert_eq!(shown_entries(&entries, ""), [0, 1, 2, 3]);
        assert_eq!(shown_entries(&entries, "   "), [0, 1, 2, 3]);
        assert_eq!(shown_entries(&entries, "apple"), [0, 3]);
        assert_eq!(shown_entries(&entries, "pie apple"), [0]);
        assert!(shown_entries(&entries, "cherry").is_empty());
    }

    #[test]
    fn section_height_for_zero_one_and_many_rows() {
        let chrome = tokens::SEARCH_HEIGHT + tokens::GAP;
        assert_eq!(section_height(0), chrome + tokens::EMPTY_STATE_HEIGHT);
        assert_eq!(section_height(1), chrome + tokens::ROW_HEIGHT);
        assert_eq!(
            section_height(2),
            chrome + 2.0 * tokens::ROW_HEIGHT + tokens::ROW_GAP
        );
        assert_eq!(
            section_height(50),
            chrome + 50.0 * tokens::ROW_HEIGHT + 49.0 * tokens::ROW_GAP
        );
    }
}
