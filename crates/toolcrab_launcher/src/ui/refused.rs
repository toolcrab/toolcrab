//! The notice above the files that names the folders macOS does not let Toolcrab read, chosen ones
//! and those below a chosen one, with a button to the place in the system's settings where the user
//! allows it.

use std::path::PathBuf;

use gpui::prelude::*;
use gpui::{App, Context, ElementId, SharedString, Window, div, px};
use gpui_component::button::Button;
use gpui_component::{ActiveTheme, v_flex};
use toolcrab_ui::{i18n, key, tokens};

use super::card::{self, BORDER, PADDING, TEXT_LINE};
use super::{LauncherModel, LauncherSection, logic, shown_locale};

const BUTTON_HEIGHT: f32 = 28.0;
/// The most folders that are named.
const MAX_NAMES: usize = 3;
/// The most characters shown of one name.
const MAX_NAME: usize = 30;

/// The height the notice with `lines` lines of text adds to the section, with the gap under it; 0
/// without a line.
pub(super) fn room(lines: usize) -> f32 {
    match lines {
        0 => 0.0,
        _ => height(lines) + tokens::GAP,
    }
}

fn height(lines: usize) -> f32 {
    2.0 * (PADDING + BORDER) + lines as f32 * TEXT_LINE + tokens::GAP + BUTTON_HEIGHT
}

/// The names of `folders`, long ones cut, and how many more there are after `MAX_NAMES`.
pub(super) fn names(folders: &[PathBuf], locale: &str) -> String {
    let short = |folder: &PathBuf| {
        let name = card::name(folder);
        if name.chars().count() <= MAX_NAME {
            return name;
        }
        let start: String = name.chars().take(MAX_NAME - 1).collect();
        format!("{}…", start.trim_end())
    };
    let names: Vec<String> = folders.iter().take(MAX_NAMES).map(short).collect();
    let names = names.join(", ");
    match folders.len().saturating_sub(MAX_NAMES) {
        0 => names,
        more => {
            let key = key!("launcher.section.files_refused_more");
            i18n::text_in(locale, key, &[("names", &names), ("number", &more)])
        }
    }
}

fn sentence(folders: &[PathBuf], locale: &str) -> String {
    let names = names(folders, locale);
    let key = key!("launcher.section.files_refused");
    i18n::text_in(locale, key, &[("names", &names)])
}

/// The button to the system's settings, still without what a click does.
pub(super) fn access_button(id: impl Into<ElementId>, cx: &App) -> Button {
    let key = key!("settings.permissions.open_settings");
    let label = i18n::text_in(&shown_locale(cx), key, &[]);
    Button::new(id).label(label).tab_stop(true)
}

impl LauncherModel {
    /// Opens the system's settings where the user allows Toolcrab to read a folder.
    pub(super) fn open_folder_access(&self) {
        self.launcher.open_folder_access();
    }
}

impl LauncherSection {
    /// The text of the notice; `None` while it does not show.
    pub(super) fn refused_text(&self, cx: &App) -> Option<String> {
        let refused = &self.model.read(cx).refused;
        logic::shows_refused(self.file_state, self.filter, refused)
            .then(|| sentence(refused, &shown_locale(cx)))
    }

    /// Counts the lines of the notice at the section's width. Holds the rows that it moves when
    /// other folders are refused than at the last call, unless the user did something since then
    /// that shows or hides it (`refused_seen` is `None`).
    pub(super) fn measure_refused(&mut self, window: &mut Window, cx: &App) {
        let refused = &self.model.read(cx).refused;
        let shown = match logic::shows_refused(self.file_state, self.filter, refused) {
            true => refused.clone(),
            false => Vec::new(),
        };
        let seen = self.refused_seen.replace(shown);
        let is_by_itself = seen.is_some() && seen != self.refused_seen;
        let lines = self.refused_text(cx).map_or(0, |text| {
            let width = self.width.get() - 2.0 * (PADDING + BORDER);
            match toolcrab_ui::wrapped_lines(&text, px(tokens::TEXT_BODY), width, window) {
                // It cannot be shaped: nothing of it shows then.
                usize::MAX => 1,
                lines => lines,
            }
        });
        if lines != self.refused_lines {
            self.refused_lines = lines;
            if is_by_itself && !self.tiles.is_empty() {
                self.guard.hold_every(cx.background_executor().now());
            }
            // For the island, which read this section's height before.
            window.request_animation_frame();
        }
    }

    /// When the notice went while its button had the keyboard, the field gets it: else no key would
    /// reach the section.
    pub(super) fn follow_refused_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.refused_lines == 0 && self.refused_focus.is_focused(window) {
            self.focus_field(window, cx);
        }
    }

    pub(super) fn render_refused(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let text = SharedString::from(self.refused_text(cx)?);
        let theme = cx.theme();
        let button = access_button("launcher-refused-open", cx)
            .debug_selector(|| "launcher-refused-open".into())
            .track_focus(&self.refused_focus)
            .outline()
            .w_full()
            .h(px(BUTTON_HEIGHT))
            .on_click(cx.listener(|this, _, _, cx| this.model.read(cx).open_folder_access()));
        Some(
            v_flex()
                .debug_selector(|| "launcher-refused".into())
                .w_full()
                .h(px(height(self.refused_lines)))
                .flex_none()
                .gap(px(tokens::GAP))
                .p(px(PADDING))
                .border(px(BORDER))
                .border_color(theme.border)
                .rounded(px(tokens::RADIUS_CONTROL))
                .text_size(px(tokens::TEXT_BODY))
                .child(
                    div()
                        .debug_selector(|| "launcher-refused-text".into())
                        .flex_none()
                        .line_height(px(TEXT_LINE))
                        .child(text),
                )
                .child(button),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(folders: &[&str]) -> String {
        let folders: Vec<PathBuf> = folders.iter().map(PathBuf::from).collect();
        sentence(&folders, "en")
    }

    #[test]
    fn it_names_at_most_three_folders_by_their_own_names() {
        let expected = |names: &str| {
            format!(
                "macOS does not let Toolcrab read: {names}. Allow access in System Settings → \
                 Privacy & Security → Files & Folders."
            )
        };
        assert_eq!(text(&["/u/Desktop"]), expected("Desktop"));
        let three = ["/u/Desktop", "/u/Documents", "/v/Мої файли"];
        assert_eq!(text(&three), expected("Desktop, Documents, Мої файли"));
        let five = [&three[..], &["/u/d", "/u/e"]].concat();
        assert_eq!(
            text(&five),
            expected("Desktop, Documents, Мої файли and 2 more")
        );
        assert_eq!(text(&["/"]), expected("/"), "a disk has no name");
        let long = format!("/u/{}", "я".repeat(200));
        assert_eq!(
            text(&[&long]),
            expected(&format!("{}…", "я".repeat(MAX_NAME - 1)))
        );
    }
}
