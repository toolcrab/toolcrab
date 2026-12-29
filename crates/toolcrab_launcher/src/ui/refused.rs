//! The notice above the list, under All and Files, that names the folders macOS does not let
//! Toolcrab read, chosen ones and those below a chosen one, with a button to the place in the
//! system's settings where the user allows it and one that ends the search in the chosen ones.

use std::path::{Path, PathBuf};

use gpui::prelude::*;
use gpui::{App, Context, ElementId, SharedString, Window, WindowTextSystem, div, px};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{ActiveTheme, v_flex};
use toolcrab_ui::clicks::OnFirstClick;
use toolcrab_ui::{i18n, key, tokens};

use super::card::{self, BORDER, PADDING, TEXT_LINE};
use super::folders::remove_all;
use super::logic::{self, FileState, Filter};
use super::{LauncherModel, LauncherSection, shown_locale};

const BUTTON_HEIGHT: f32 = 28.0;
/// The most folders that are named.
const MAX_NAMES: usize = 3;
/// The most characters shown of one name.
const MAX_NAME: usize = 30;

/// What gives the notice its height.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Content {
    /// The lines of its text; 0 while it does not show.
    pub(super) lines: usize,
    /// Whether the button that ends the search in the refused folders is there.
    pub(super) has_skip: bool,
}

/// The height the notice adds to the section, with the gap under it; 0 while it does not show.
pub(super) fn room(content: Content) -> f32 {
    match content.lines {
        0 => 0.0,
        _ => height(content) + tokens::GAP,
    }
}

fn height(content: Content) -> f32 {
    let buttons = 1.0 + f32::from(u8::from(content.has_skip));
    2.0 * (PADDING + BORDER)
        + content.lines as f32 * TEXT_LINE
        + buttons * (tokens::GAP + BUTTON_HEIGHT)
}

/// The names of `folders`, long ones cut, and how many more there are after [`MAX_NAMES`].
pub(super) fn names(folders: &[PathBuf], locale: &str) -> String {
    let names: Vec<String> = folders.iter().map(|folder| short_name(folder)).collect();
    listed(&names, locale)
}

/// The name of `folder`, cut when it is long.
pub(super) fn short_name(folder: &Path) -> String {
    let name = card::name(folder);
    if name.chars().count() <= MAX_NAME {
        return name;
    }
    let start: String = name.chars().take(MAX_NAME - 1).collect();
    format!("{}…", start.trim_end())
}

/// The first [`MAX_NAMES`] of `names` and how many more there are.
pub(super) fn listed(names: &[String], locale: &str) -> String {
    let more = names.len().saturating_sub(MAX_NAMES);
    let names = names[..names.len() - more].join(", ");
    match more {
        0 => names,
        more => {
            let key = key!("launcher.section.files_refused_more");
            i18n::text_in(locale, key, &[("names", &names), ("number", &more)])
        }
    }
}

/// `names` is what [`names`] gave.
pub(super) fn sentence(names: &str, locale: &str) -> String {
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

    /// The refused folders by the names the system's settings have for them; empty when none is.
    pub(super) fn refused_names(&self, cx: &App) -> String {
        let folders = logic::named_as_guarded(&self.refused, &self.files.guarded());
        names(&folders, &shown_locale(cx))
    }

    /// The text of the notice; `None` when it does not show for `files` and `filter`.
    fn refused_text(&self, files: FileState, filter: Filter, cx: &App) -> Option<String> {
        logic::shows_refused(files, filter, &self.refused)
            .then(|| sentence(&self.refused_names(cx), &shown_locale(cx)))
    }

    /// What the notice holds in a section `width` points wide. In the theme's font, as `Root` draws,
    /// so it needs no window.
    pub(super) fn refused_content(
        &self,
        files: FileState,
        filter: Filter,
        width: f32,
        text_system: &WindowTextSystem,
        cx: &App,
    ) -> Content {
        let Some(text) = self.refused_text(files, filter, cx) else {
            return Content::default();
        };
        let font = gpui::font(cx.theme().font_family.clone());
        let (size, width) = (px(tokens::TEXT_BODY), width - 2.0 * (PADDING + BORDER));
        let lines = match toolcrab_ui::wrapped_lines_in(&text, font, size, width, text_system) {
            usize::MAX => 1,
            lines => lines,
        };
        Content {
            lines,
            has_skip: !self.refused_themselves.is_empty(),
        }
    }
}

impl LauncherSection {
    /// The text of the notice; `None` while it does not show.
    pub(super) fn refused_text(&self, cx: &App) -> Option<String> {
        let model = self.model.read(cx);
        model.refused_text(self.file_state, self.filter, cx)
    }

    /// Measures the notice at the section's width. Holds the rows that it moves when other folders
    /// are refused than at the last call or the second button came or went, unless the user did
    /// something since then that shows or hides it (`refused_seen` is `None`).
    ///
    /// Decision record: `docs/adr/0049-launcher-render-follows-state.md`.
    pub(super) fn measure_refused(&mut self, window: &mut Window, cx: &App) {
        let model = self.model.read(cx);
        let (files, filter, width) = (self.file_state, self.filter, self.width.get());
        let shown = match logic::shows_refused(files, filter, &model.refused) {
            true => model.refused.clone(),
            false => Vec::new(),
        };
        let seen = self.refused_seen.replace(shown);
        let content = model.refused_content(files, filter, width, window.text_system(), cx);
        let is_other =
            seen != self.refused_seen || content.has_skip != self.refused_content.has_skip;
        let is_by_itself = seen.is_some() && is_other;
        if content != self.refused_content {
            self.refused_content = content;
            if is_by_itself && !self.tiles.is_empty() {
                self.guard.hold_every(cx.background_executor().now());
            }
            window.request_animation_frame();
        }
    }

    /// When a button of the notice went while it had the keyboard, the field gets it: else no key
    /// would reach the section.
    pub(super) fn follow_refused_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Content { lines, has_skip } = self.refused_content;
        let [open, skip] = &self.refused_focus;
        let is_open_lost = lines == 0 && open.is_focused(window);
        if is_open_lost || (!has_skip && skip.is_focused(window)) {
            self.focus_field(window, cx);
        }
    }

    pub(super) fn render_refused(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let text = SharedString::from(self.refused_text(cx)?);
        let theme = cx.theme();
        let [open_focus, skip_focus] = &self.refused_focus;
        let open = access_button("launcher-refused-open", cx)
            .debug_selector(|| "launcher-refused-open".into())
            .track_focus(open_focus)
            .outline()
            .w_full()
            .h(px(BUTTON_HEIGHT))
            .on_first_click(cx.listener(|this, _, _, cx| {
                // The panel may close as soon as the settings come to the front.
                this.keep_search(cx);
                this.model.read(cx).open_folder_access();
            }));
        let skip = self.refused_content.has_skip.then(|| {
            let key = key!("launcher.section.files_refused_skip");
            let model = self.model.clone();
            Button::new("launcher-refused-skip")
                .debug_selector(|| "launcher-refused-skip".into())
                .label(i18n::text_in(&shown_locale(cx), key, &[]))
                .tab_stop(true)
                .track_focus(skip_focus)
                .ghost()
                .w_full()
                .h(px(BUTTON_HEIGHT))
                .on_first_click(move |_, _, cx| {
                    let refused = model.read(cx).refused_themselves.clone();
                    remove_all(&refused, cx);
                })
        });
        Some(
            v_flex()
                .debug_selector(|| "launcher-refused".into())
                .w_full()
                .h(px(height(self.refused_content)))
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
                .child(open)
                .children(skip),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(folders: &[&str]) -> String {
        let folders: Vec<PathBuf> = folders.iter().map(PathBuf::from).collect();
        sentence(&names(&folders, "en"), "en")
    }

    #[test]
    fn it_names_at_most_three_folders_by_their_own_names() {
        let expected = |names: &str| {
            format!(
                "macOS blocks access to: {names}. Press “Open System Settings”, find Toolcrab in \
                 the list and allow it."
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
