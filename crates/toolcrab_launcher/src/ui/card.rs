//! The first-run card of the file search: it offers the user's own folders with check marks, and
//! one button chooses them. Until that click nothing is stored and no folder is read, not even to
//! see whether it is there.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use gpui::prelude::*;
use gpui::{AnyElement, App, Context, FontWeight, SharedString, Window, div, px};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::checkbox::Checkbox;
use gpui_component::{ActiveTheme, Disableable, v_flex};
use serde_json::json;
use toolcrab_platform::UserFolders;
use toolcrab_ui::{host, i18n, key, tokens};

use super::folders::with_added;
use super::logic::{self, FileState, Row};
use super::{LauncherModel, LauncherSection};
use crate::ID;

const PADDING: f32 = 12.0;
const BORDER: f32 = 1.0;
const TITLE_LINE: f32 = 20.0;
const TEXT_LINE: f32 = 18.0;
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
    folders: usize,
    lines: usize,
    /// Shown instead of the current language, which all tests of the process share.
    #[cfg(test)]
    pub(super) locale: Option<&'static str>,
}

impl Card {
    pub(super) fn row(&self) -> Row {
        Row::Card {
            folders: self.folders,
            lines: self.lines,
        }
    }

    fn text(&self, key: &str) -> String {
        #[cfg(test)]
        if let Some(locale) = self.locale {
            return i18n::text_in(locale, key, &[]);
        }
        i18n::text(key, &[])
    }

    fn sentence(&self) -> String {
        self.text(key!("launcher.section.card_text"))
    }
}

/// The folder's own name; the whole path of one without, such as a disk.
fn name(folder: &Path) -> String {
    let name = folder.file_name().unwrap_or(folder.as_os_str());
    name.to_string_lossy().into_owned()
}

impl LauncherModel {
    /// Offers `folders` on the first-run card, but for one that the setting cannot hold.
    pub(super) fn offer_folders(&mut self, folders: &UserFolders) {
        let all = folders.all().into_iter().map(Path::to_path_buf).collect();
        self.offered = with_added(&[], all).unwrap_or_default();
    }
}

impl LauncherSection {
    /// Counts the card's folders and the lines of its text at the section's width.
    pub(super) fn measure_card(&mut self, window: &mut Window, cx: &App) {
        if self.file_state != FileState::NotSetUp {
            return;
        }
        let width = self.width.get() - 2.0 * (PADDING + BORDER);
        let size = px(tokens::TEXT_BODY);
        let lines = toolcrab_ui::wrapped_lines(&self.card.sentence(), size, width, window);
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
        let text = div()
            .debug_selector(|| "launcher-card-text".into())
            .flex_none()
            .line_height(px(TEXT_LINE))
            .text_color(theme.muted_foreground)
            .child(self.card.sentence());
        let more = Button::new("launcher-card-more")
            .debug_selector(|| "launcher-card-more".into())
            .outline()
            .w_full()
            .h(px(BUTTON_HEIGHT))
            .label(self.card.text(key!("launcher.section.card_more")))
            .on_click(|_, _, cx| {
                // The click may come from the main window, which is about to change page.
                cx.defer(|cx| host::show_settings(ID, cx));
            });
        let card = v_flex()
            .debug_selector(|| "launcher-card".into())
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
            return card.child(text).child(more).into_any_element();
        }
        let title = div()
            .debug_selector(|| "launcher-card-title".into())
            .flex_none()
            .h(px(TITLE_LINE))
            .line_height(px(TITLE_LINE))
            .font_weight(FontWeight::SEMIBOLD)
            .truncate()
            .child(self.card.text(key!("launcher.section.card_title")));
        let boxes = offered.iter().enumerate();
        let boxes = boxes.map(|(i, folder)| self.render_box(i, folder, cx));
        let view = cx.weak_entity();
        let confirm = Button::new("launcher-card-confirm")
            .debug_selector(|| "launcher-card-confirm".into())
            .primary()
            .w_full()
            .h(px(BUTTON_HEIGHT))
            .label(self.card.text(key!("launcher.section.card_confirm")))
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
            .child(text)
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
    if section.model.read(cx).file_state(cx) != FileState::NotSetUp {
        return None;
    }
    with_added(&[], section.checked_folders(cx))
}

/// The folders first: the search must not be on without them. At once, as the system's question
/// about the first folder may close the section.
fn store(folders: Vec<PathBuf>, cx: &mut App) {
    host::store("launcher.folders", json!(folders), cx);
    host::store("launcher.files", json!(true), cx);
}
