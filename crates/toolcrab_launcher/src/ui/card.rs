//! The user's own folders for the file search. The first opening by the user chooses them all
//! (`take_offered`). While none is chosen, as after the user removed them, a card offers them with
//! check marks, and one button chooses them; until that click nothing is stored and no folder is
//! listed. Only folders that exist are offered: each start asks the disk (`offer_existing`).

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use gpui::prelude::*;
use gpui::{AnyElement, App, Context, Entity, FontWeight, SharedString, Window, div, px};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::checkbox::Checkbox;
use gpui_component::{ActiveTheme, Disableable, v_flex};
use serde_json::json;
use toolcrab_platform::UserFolders;
use toolcrab_ui::{host, i18n, key, opener, tokens};

use super::folders::with_added;
use super::logic::{self, Row};
use super::{LauncherModel, LauncherSection, shown_locale};
use crate::{ID, LauncherSettings};

pub(super) const PADDING: f32 = 12.0;
pub(super) const BORDER: f32 = 1.0;
const TITLE_LINE: f32 = 20.0;
pub(super) const TEXT_LINE: f32 = 18.0;
const BOX_HEIGHT: f32 = 24.0;
/// As high as the search field.
const BUTTON_HEIGHT: f32 = logic::SEARCH_HEIGHT;

/// The card's height with `folders` check boxes and `lines` lines of text. Without a folder it
/// has only the text and the button to the settings.
pub(super) fn height(folders: usize, lines: usize) -> f32 {
    let always = 2.0 * (PADDING + BORDER) + lines as f32 * TEXT_LINE + tokens::GAP + BUTTON_HEIGHT;
    match folders {
        0 => always,
        _ => {
            let boxes = folders as f32 * BOX_HEIGHT;
            always + TITLE_LINE + boxes + BUTTON_HEIGHT + 3.0 * tokens::GAP
        }
    }
}

/// What a section keeps for its card.
#[derive(Default)]
pub(super) struct Card {
    /// The offered folders whose check mark the user took away.
    unchecked: HashSet<PathBuf>,
    /// How many folders are offered and how many lines the text takes, as last measured.
    pub(super) folders: usize,
    lines: usize,
}

impl Card {
    pub(super) fn row(&self) -> Row {
        Row::Card {
            folders: self.folders,
            lines: self.lines,
        }
    }
}

fn text(key: &str, cx: &App) -> String {
    i18n::text_in(&shown_locale(cx), key, &[])
}

fn sentence(cx: &App) -> String {
    text(key!("launcher.section.card_text"), cx)
}

/// The folder's own name; the whole path of one without, such as a disk.
pub(super) fn name(folder: &Path) -> String {
    let name = folder.file_name().unwrap_or(folder.as_os_str());
    name.to_string_lossy().into_owned()
}

impl LauncherModel {
    /// Offers `folders` on the card, but for one that the setting cannot hold.
    pub fn offer_folders(&mut self, folders: &UserFolders) {
        let all = folders.all().into_iter().map(Path::to_path_buf).collect();
        self.offered = with_added(&[], all).unwrap_or_default();
    }
}

/// Offers those of `folders` that exist, once the disk has told, which a dead network disk may
/// never do.
pub(super) fn offer_existing(model: &Entity<LauncherModel>, folders: UserFolders, cx: &mut App) {
    let there = cx.background_spawn(async move { folders.existing() });
    let model = model.downgrade();
    cx.spawn(async move |cx| {
        let there = there.await;
        // An error: the app closes.
        let _ = model.update(cx, |model, cx| {
            model.offer_folders(&there);
            cx.notify();
        });
    })
    .detach();
}

impl LauncherSection {
    /// Chooses the offered folders, once in each opening and only when the user asked for it: an
    /// opening by an agent waits until the user asks for the section too.
    pub(super) fn choose_for_user(&mut self, window: &Window, cx: &mut Context<Self>) {
        if opener::shown_by_agent(window, cx) || !std::mem::take(&mut self.awaits_user) {
            return;
        }
        // Stored outside of an update of the view: the host may look at any section.
        let model = self.model.clone();
        cx.defer(move |cx| take_offered(&model, cx));
    }

    /// Counts the card's folders and the lines of its text at the section's width.
    pub(super) fn measure_card(&mut self, window: &mut Window, cx: &App) {
        if !self.file_state.wants_folders() {
            return;
        }
        let width = self.width.get() - 2.0 * (PADDING + BORDER);
        let size = px(tokens::TEXT_BODY);
        let lines = toolcrab_ui::wrapped_lines(&sentence(cx), size, width, window);
        // `usize::MAX` for a text that cannot be shaped: nothing of it shows then.
        let lines = if lines == usize::MAX { 1 } else { lines };
        let folders = self.model.read(cx).offered.len();
        if (folders, lines) != (self.card.folders, self.card.lines) {
            (self.card.folders, self.card.lines) = (folders, lines);
            self.lay_out();
            // For the island, which read this section's height before.
            window.request_animation_frame();
        }
    }

    /// The offered folders that are checked, in the order they are offered.
    fn checked_folders(&self, cx: &App) -> Vec<PathBuf> {
        let mut folders = self.model.read(cx).offered.clone();
        folders.retain(|folder| !self.card.unchecked.contains(folder));
        folders
    }

    /// `lines`: how many its text takes.
    pub(super) fn render_card(&self, lines: usize, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let offered = &self.model.read(cx).offered;
        let explanation = div()
            .debug_selector(|| "launcher-card-text".into())
            .flex_none()
            .line_height(px(TEXT_LINE))
            .text_color(theme.muted_foreground)
            .child(sentence(cx));
        let more = Button::new("launcher-card-more")
            .debug_selector(|| "launcher-card-more".into())
            .outline()
            .w_full()
            .h(px(BUTTON_HEIGHT))
            .label(text(key!("launcher.section.card_more"), cx))
            .on_click(|_, _, cx| {
                // The click may come from the main window, which is about to change page.
                cx.defer(|cx| host::show_settings(ID, cx));
            });
        let card = v_flex()
            .debug_selector(|| "launcher-card".into())
            .track_focus(&self.card_focus)
            // gpui runs it before the listener that would give the card the keyboard.
            .on_any_mouse_down(|_, window, _| window.prevent_default())
            .w_full()
            .h(px(height(offered.len(), lines)))
            .flex_none()
            .gap(px(tokens::GAP))
            .p(px(PADDING))
            .border(px(BORDER))
            .border_color(theme.border)
            .rounded(px(tokens::RADIUS_CONTROL))
            .text_size(px(tokens::TEXT_BODY));
        if offered.is_empty() {
            return card.child(explanation).child(more).into_any_element();
        }
        let title = div()
            .debug_selector(|| "launcher-card-title".into())
            .flex_none()
            .h(px(TITLE_LINE))
            .line_height(px(TITLE_LINE))
            .font_weight(FontWeight::SEMIBOLD)
            .truncate()
            .child(text(key!("launcher.section.card_title"), cx));
        let boxes = offered.iter().enumerate();
        let boxes = boxes.map(|(i, folder)| self.render_box(i, folder, cx));
        let view = cx.weak_entity();
        let confirm = Button::new("launcher-card-confirm")
            .debug_selector(|| "launcher-card-confirm".into())
            .primary()
            .w_full()
            .h(px(BUTTON_HEIGHT))
            .label(text(key!("launcher.section.card_confirm"), cx))
            .disabled(self.checked_folders(cx).is_empty())
            .on_click(move |_, window, cx| {
                // Stored outside of an update of the view: the host may look at any section.
                let Some(view) = view.upgrade() else { return };
                let Some(folders) = folders_to_store(view.read(cx), cx) else {
                    return;
                };
                store(folders, cx);
                // The focused button goes with the card.
                view.update(cx, |this, cx| this.focus_field(window, cx));
            });
        card.child(title)
            .child(explanation)
            .child(v_flex().flex_none().children(boxes))
            .child(confirm)
            .child(more)
            .into_any_element()
    }

    fn render_box(&self, i: usize, folder: &Path, cx: &Context<Self>) -> Checkbox {
        let name = SharedString::from(name(folder));
        let whole = folder.display().to_string();
        let folder = folder.to_path_buf();
        Checkbox::new(("launcher-card-folder", i))
            .debug_selector(move || format!("launcher-card-folder-{i}"))
            .w_full()
            .h(px(BOX_HEIGHT))
            .items_center()
            .text_size(px(tokens::TEXT_BODY))
            .accessibility_label(name.clone())
            .child(div().truncate().child(name))
            .tooltip(toolcrab_ui::tooltip::text(whole))
            .checked(!self.card.unchecked.contains(&folder))
            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                if *checked {
                    this.card.unchecked.remove(&folder);
                } else {
                    this.card.unchecked.insert(folder.clone());
                }
                cx.notify();
            }))
    }
}

/// The list to store for a click on the button of `section`'s card; `None` when folders were
/// chosen since it was drawn, or none is checked.
fn folders_to_store(section: &LauncherSection, cx: &App) -> Option<Vec<PathBuf>> {
    if !section.model.read(cx).file_state(cx).wants_folders() {
        return None;
    }
    with_added(&[], section.checked_folders(cx))
}

/// Whether the user has decided neither: `launcher.folders` is not in the config, whatever it would
/// hold, and `launcher.files` is not there as off. False while the config could not be read, as it may
/// hold the user's choice.
pub(super) fn is_undecided(cx: &App) -> bool {
    if host::config_unread(cx) {
        return false;
    }
    let settings = host::settings(cx);
    let is_off = settings.has_key(ID, "files") && !host::section::<LauncherSettings>(cx, ID).files;
    !is_off && !settings.has_key(ID, "folders")
}

/// Chooses the folders `model` offers and turns the file search on, while `is_undecided`. For
/// an opening of the launcher by the user and for the switch; the system may ask the user about each folder then.
pub(super) fn take_offered(model: &Entity<LauncherModel>, cx: &mut App) {
    if !is_undecided(cx) {
        return;
    }
    if let Some(folders) = with_added(&[], model.read(cx).offered.clone()) {
        store(folders, cx);
    }
}

/// The folders first: the card must not turn the search on without them. At once, as the system's
/// question about the first folder may close the section.
fn store(folders: Vec<PathBuf>, cx: &mut App) {
    host::store("launcher.folders", json!(folders), cx);
    turn_on(cx);
}

/// Turns the file search on once the config has the folders.
pub(super) fn turn_on(cx: &mut App) {
    // Refused by the host: the switch would ask for them again, without end.
    if host::settings(cx).has_key(ID, "folders") {
        host::store("launcher.files", json!(true), cx);
    }
}
