//! The text under the line that says no file was found: the folders that were searched for it, and
//! the chosen ones that were not.

use std::collections::HashSet;
use std::path::PathBuf;

use gpui::prelude::*;
use gpui::{AnyElement, App, Context, Window, div, px};
use gpui_component::ActiveTheme;
use toolcrab_ui::{i18n, key, tokens};

use super::logic::{self, FileState, Filter};
use super::{LauncherSection, refused, shown_locale};
use crate::service::files::roots::FolderState;
use crate::service::files::service::FolderStatus;

const LINE: f32 = 15.0;

/// The height of `lines` lines of the text.
pub(super) fn height(lines: usize) -> f32 {
    lines as f32 * LINE
}

/// `folders`, but one of `read_before` that is read again keeps the state it had in `before`, the
/// last answer, as its files from then are searched meanwhile. Without such a state it was read.
pub(super) fn settled(
    before: &[FolderStatus],
    folders: &[FolderStatus],
    read_before: &HashSet<PathBuf>,
) -> Vec<FolderStatus> {
    let is_read =
        |state: &FolderState| matches!(state, FolderState::Waiting | FolderState::Reading);
    let mut folders = folders.to_vec();
    for status in &mut folders {
        if is_read(&status.state) && read_before.contains(&status.chosen) {
            let old = before.iter().find(|old| old.chosen == status.chosen);
            let old = old.map(|old| &old.state).filter(|state| !is_read(state));
            status.state = old.cloned().unwrap_or(FolderState::Ready);
        }
    }
    folders
}

/// Where files were searched and where not, in the order of `folders`; `None` when neither names a
/// folder. One read together with another is not named, nor one whose first reading has not ended
/// ([`settled`]).
fn sentence(folders: &[FolderStatus], filter: Filter, locale: &str) -> Option<String> {
    let (mut searched, mut left_out) = (Vec::new(), Vec::new());
    for status in folders {
        let name = refused::short_name(&status.chosen);
        match status.state {
            FolderState::Ready if status.cut => {
                let key = key!("launcher.section.files_searched_part");
                searched.push(i18n::text_in(locale, key, &[("name", &name)]));
            }
            FolderState::Ready => searched.push(name),
            FolderState::Stopped
            | FolderState::PrivacyRefused
            | FolderState::NoRights
            | FolderState::NotConnected
            | FolderState::NotAnswering
            | FolderState::NotAFolder
            | FolderState::NotDownloaded => left_out.push(name),
            FolderState::Waiting
            | FolderState::Reading
            | FolderState::SameAs(_)
            | FolderState::Inside(_) => {}
        }
    }
    let searched_key = match filter {
        Filter::Files => key!("launcher.section.files_searched"),
        _ => key!("launcher.section.files_searched_all"),
    };
    let left_out_key = key!("launcher.section.files_not_searched");
    let parts = [(searched_key, searched), (left_out_key, left_out)];
    let parts = parts.into_iter().filter(|(_, names)| !names.is_empty());
    let parts: Vec<String> = parts
        .map(|(key, names)| {
            let names = refused::listed(&names, locale);
            i18n::text_in(locale, key, &[("names", &names)])
        })
        .collect();
    (!parts.is_empty()).then(|| parts.join(" · "))
}

impl LauncherSection {
    pub(super) fn searched_text(&self, cx: &App) -> Option<String> {
        let folders = &self.model.read(cx).settled;
        sentence(folders, self.filter, &shown_locale(cx))
    }

    /// The width of the list, which the pane beside it makes narrower than the section.
    fn list_width(&self) -> f32 {
        match self.has_pane() {
            true => self.width.get() - logic::PANE_GAP - logic::PANE_WIDTH,
            false => self.width.get(),
        }
    }

    /// Counts the lines of the text at the width of the list as soon as the field asks for files, so
    /// that the section has its height when the text shows.
    pub(super) fn measure_searched(&mut self, window: &mut Window, cx: &App) {
        let may_show = self.file_state == FileState::Ready && self.asked.asks_files();
        let text = may_show.then(|| self.searched_text(cx)).flatten();
        let lines = text.map_or(0, |text| {
            let size = px(tokens::TEXT_SMALL);
            match toolcrab_ui::wrapped_lines(&text, size, self.list_width(), window) {
                // It cannot be shaped: nothing of it shows then.
                usize::MAX => 1,
                lines => lines,
            }
        });
        if lines != self.searched_lines {
            self.searched_lines = lines;
            self.lay_out();
            // For the island, which read this section's height before.
            window.request_animation_frame();
        }
    }

    pub(super) fn render_searched(&self, lines: usize, cx: &Context<Self>) -> AnyElement {
        div()
            .w_full()
            .h(px(height(lines)))
            .flex_none()
            .child(
                div()
                    .debug_selector(|| "launcher-searched".into())
                    .w_full()
                    .text_center()
                    .text_size(px(tokens::TEXT_SMALL))
                    .line_height(px(LINE))
                    .text_color(cx.theme().muted_foreground)
                    .children(self.searched_text(cx)),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use FolderState::*;

    use super::*;

    fn status(name: &str, state: FolderState) -> FolderStatus {
        FolderStatus {
            chosen: format!("/u/{name}").into(),
            state,
            entries: 0,
            cut: false,
            added: 0,
            is_in_index: false,
            is_still_refused: false,
            refused: Vec::new(),
        }
    }

    fn text(folders: &[(&str, FolderState)]) -> Option<String> {
        let folders = folders.iter().cloned();
        let folders: Vec<_> = folders.map(|(name, state)| status(name, state)).collect();
        sentence(&folders, Filter::Files, "en")
    }

    #[test]
    fn it_names_the_searched_folders_and_then_the_others() {
        let both = [("Desktop", Ready), ("Documents", Ready)];
        assert_eq!(
            text(&both).as_deref(),
            Some("Searched in: Desktop, Documents")
        );
        let folders = both.map(|(name, state)| status(name, state));
        assert_eq!(
            sentence(&folders, Filter::All, "en").as_deref(),
            Some("Files searched in: Desktop, Documents")
        );
        for state in [
            Stopped,
            PrivacyRefused,
            NoRights,
            NotConnected,
            NotAnswering,
            NotAFolder,
            NotDownloaded,
        ] {
            assert_eq!(
                text(&[("Disk", state.clone()), ("Desktop", Ready)]).as_deref(),
                Some("Searched in: Desktop · Not searched: Disk"),
                "{state:?}"
            );
            assert_eq!(
                text(&[("Disk", state.clone())]).as_deref(),
                Some("Not searched: Disk"),
                "{state:?}"
            );
        }
    }

    #[test]
    fn a_folder_that_failed_is_not_searched_though_it_has_files_from_before() {
        let mut disk = status("Disk", NotConnected);
        disk.entries = 5;
        let text = sentence(&[disk], Filter::Files, "en");
        assert_eq!(text.as_deref(), Some("Not searched: Disk"));
    }

    #[test]
    fn a_folder_searched_in_part_has_a_mark_also_after_a_long_name() {
        let mut folders = [status("Desktop", Ready), status(&"d".repeat(50), Ready)];
        folders[1].cut = true;
        let expected = format!("Searched in: Desktop, {}… (in part)", "d".repeat(29));
        assert_eq!(sentence(&folders, Filter::Files, "en"), Some(expected));
    }

    #[test]
    fn it_names_no_folder_read_with_another_or_still_read() {
        let folders = [
            ("Desktop", Ready),
            ("Again", SameAs("/u/Desktop".into())),
            ("Below", Inside("/u/Desktop".into())),
            ("Next", Waiting),
            ("Now", Reading),
        ];
        assert_eq!(text(&folders).as_deref(), Some("Searched in: Desktop"));
        assert_eq!(text(&folders[1..]), None);
        assert_eq!(text(&[]), None);
    }

    #[test]
    fn a_folder_read_again_keeps_its_part_of_the_text_and_one_in_its_first_reading_has_none() {
        let mut before = [
            status("Desktop", Ready),
            status("Documents", Ready),
            status("Disk", NotConnected),
        ];
        before[1].cut = true;
        let text = |folders: &[FolderStatus]| sentence(folders, Filter::Files, "en");
        let expected = "Searched in: Desktop, Documents (in part) · Not searched: Disk";
        assert_eq!(text(&before).as_deref(), Some(expected));
        let read_before = before.iter().map(|old| old.chosen.clone()).collect();
        let mut last = before.to_vec();
        for state in [Waiting, Reading] {
            let mut now = before.to_vec();
            now.push(status("New", state.clone()));
            now.iter_mut()
                .for_each(|status| status.state = state.clone());
            last = settled(&last, &now, &read_before);
            assert_eq!(text(&last).as_deref(), Some(expected), "{state:?}");
        }
        let now = [status("Desktop", Waiting)];
        let first_seen = settled(&[], &now, &read_before);
        assert_eq!(text(&first_seen).as_deref(), Some("Searched in: Desktop"));
    }

    #[test]
    fn it_counts_the_names_after_three_in_each_part() {
        let names = ["a", "b", "c", "d", "e"];
        let ready = names.map(|name| (name, Ready));
        let searched = "Searched in: a, b, c and 2 more";
        assert_eq!(text(&ready).as_deref(), Some(searched));
        let all = [ready, names.map(|name| (name, Stopped))].concat();
        let expected = format!("{searched} · Not searched: a, b, c and 2 more");
        assert_eq!(text(&all), Some(expected));
    }
}
