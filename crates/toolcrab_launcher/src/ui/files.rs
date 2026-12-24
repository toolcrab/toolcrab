//! The files in the section: when their search is asked, what its answer and its state change, how
//! a file's row looks, and how a file is opened or shown in its folder.

use std::path::PathBuf;
use std::sync::Arc;

use futures::channel::oneshot;
use gpui::prelude::*;
use gpui::{AnyElement, App, Context, FontWeight, Role, SharedString, div, px};
use gpui_component::button::Button;
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Icon, Sizable, h_flex, v_flex};
use toolcrab_platform::utc_offset;
use toolcrab_ui::{Lucide, host, i18n, labelled_icon_button, t, tokens};

use super::logic::{self, FileAnswer, FileHeading, FileState, Layout, Tile, TileKind};
use super::times::{self, Times};
use super::{LINE_ICON_SIZE, LINE_NAME_SIZE, LauncherModel, LauncherSection, Ran};
use crate::service::files::find::{Only, Spans};
use crate::service::files::search::{FileResults, FileRow};
use crate::service::launcher::{FileOpening, OpenError};
use crate::{ID, LauncherSettings};

const KIND_ICON_SIZE: f32 = 24.0;
const CLOUD_SIZE: f32 = 16.0;
const REVEAL_SIZE: f32 = 28.0;
const FOLDER_LINE: f32 = 14.0;

/// What the user does with a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FileUse {
    Open,
    /// Show it in its folder.
    Reveal,
}

impl LauncherModel {
    /// Asks for the files that match `text`; the number of the request (`FileSearch::ask`).
    pub fn ask_files(&self, text: &str, spans: &Spans, only: Option<Only>) -> u64 {
        self.file_search.ask(text, spans, only)
    }

    /// The last answer, which may be that to another section.
    pub fn file_results(&self) -> Arc<FileResults> {
        self.file_search.results()
    }

    /// How far the search for files is, by the settings and the states of the folders.
    pub fn file_state(&self, cx: &App) -> FileState {
        let settings = host::section::<LauncherSettings>(cx, ID);
        logic::file_state(&settings, &self.folders, |chosen| {
            self.read_before.contains(chosen)
        })
    }

    /// Opens the file at `path`, named `name`; see [`Self::follow_file`].
    fn open_file(
        &mut self,
        path: PathBuf,
        name: String,
        cx: &mut Context<Self>,
    ) -> oneshot::Receiver<()> {
        let opening = self.launcher.open_file(&path);
        self.follow_file(opening, path, name, cx)
    }

    /// Shows the file at `path`, named `name`, in its folder; see [`Self::follow_file`].
    fn reveal_file(
        &mut self,
        path: PathBuf,
        name: String,
        cx: &mut Context<Self>,
    ) -> oneshot::Receiver<()> {
        let opening = self.launcher.reveal(&path);
        self.follow_file(opening, path, name, cx)
    }

    /// Keeps the failure of `opening` as [`Self::open`] does; a file that is gone leaves the
    /// answers. The result ends, always as cancelled, with the opening.
    fn follow_file<T: 'static>(
        &mut self,
        opening: FileOpening<T>,
        path: PathBuf,
        name: String,
        cx: &mut Context<Self>,
    ) -> oneshot::Receiver<()> {
        let (under_way, ended) = oneshot::channel();
        cx.spawn(async move |model, cx| {
            // Dropped on every way out.
            let _under_way = under_way;
            let Ok(result) = opening.await else { return };
            let result = result.map(drop);
            let _ = model.update(cx, |model, cx| {
                if result == Err(OpenError::FileGone) {
                    model.file_search.forget(&path);
                }
                if let Some(failed) = logic::fails(&result) {
                    model.settle(Ran::File, name, failed, cx);
                }
            });
        })
        .detach();
        ended
    }
}

impl LauncherSection {
    /// Does `file_use` with `file`, whose tile has `key`, and holds the tile until that ended: a
    /// slow disk may answer long after the guard's time.
    pub(super) fn use_file(
        &mut self,
        key: String,
        file: &FileRow,
        file_use: FileUse,
        cx: &mut Context<Self>,
    ) {
        let (path, name) = (file.path.clone(), file.name.clone());
        let ended = self.model.update(cx, |model, cx| match file_use {
            FileUse::Open => model.open_file(path, name, cx),
            FileUse::Reveal => model.reveal_file(path, name, cx),
        });
        self.guard.hold_pending(&key);
        cx.spawn(async move |this, cx| {
            let _ = ended.await;
            let _ = this.update(cx, |this, _| this.guard.release_pending(&key));
        })
        .detach();
    }

    /// The row of the file at `index`, the same in both layouts but for the sizes that match the
    /// apps beside it. `last`: no row follows.
    pub(super) fn render_file(
        &self,
        index: usize,
        last: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tile = self.tiles[index].clone();
        let TileKind::File(file) = &tile.kind else {
            return div().into_any_element();
        };
        let id = format!("launcher-{:?}-{}", tile.group, tile.key);
        let theme = cx.theme();
        let (hover, outline) = (theme.list_hover, theme.foreground);
        let (icon_width, name_size, name_line) = match self.layout {
            Layout::Grid => (KIND_ICON_SIZE, tokens::TEXT_BODY, 18.0),
            Layout::List => (LINE_ICON_SIZE, LINE_NAME_SIZE, 22.0),
        };
        let icon = h_flex()
            .flex_none()
            .w(px(icon_width))
            .justify_center()
            .child(
                Icon::from(logic::file_icon(file))
                    .size(px(KIND_ICON_SIZE))
                    .text_color(theme.muted_foreground),
            );
        let whole = format!("{}\n{}", file.name, file.folder);
        let text = v_flex()
            .debug_selector(|| format!("{id}-text"))
            .id(SharedString::from(format!("{id}-text")))
            .flex_1()
            .min_w_0()
            .child(
                div()
                    .h(px(name_line))
                    .line_height(px(name_line))
                    .text_size(px(name_size))
                    .truncate()
                    .child(file.name.clone()),
            )
            .child(
                div()
                    .h(px(FOLDER_LINE))
                    .line_height(px(FOLDER_LINE))
                    .text_size(px(tokens::TEXT_SMALL))
                    .text_color(theme.muted_foreground)
                    .truncate()
                    .child(file.folder.clone()),
            )
            .tooltip(move |window, cx| {
                Tooltip::new(toolcrab_ui::tooltip::text(&whole)).build(window, cx)
            });
        let cloud = file.is_cloud_only.then(|| {
            let (mark, name) = (format!("{id}-cloud"), t!("launcher.section.in_cloud"));
            div()
                .debug_selector(|| mark.clone())
                .id(SharedString::from(mark))
                .role(Role::Image)
                .aria_label(name.clone())
                .flex_none()
                .child(
                    Icon::from(Lucide::Cloud)
                        .size(px(CLOUD_SIZE))
                        .text_color(theme.muted_foreground),
                )
                .tooltip(move |window, cx| {
                    Tooltip::new(toolcrab_ui::tooltip::text(&name)).build(window, cx)
                })
        });
        let row = h_flex()
            .debug_selector(|| id.clone())
            .id(SharedString::from(id.clone()))
            .role(Role::Button)
            .aria_label(tile.label())
            .w_full()
            .h(px(logic::FILE_HEIGHT))
            .map(|this| match self.layout {
                Layout::Grid => this.px_2().gap_2(),
                Layout::List => this.px_3().gap_3(),
            })
            .border_2()
            .border_color(gpui::transparent_black())
            .rounded(px(tokens::RADIUS_CONTROL))
            .cursor_pointer()
            .when(index == self.selected, |this| {
                this.border_color(theme.primary).bg(theme.accent)
            })
            .hover(move |style| style.border_color(outline).bg(hover))
            .child(icon)
            .child(text)
            .children(cloud)
            .child(reveal_button(&id, &tile, cx))
            .on_click(cx.listener(move |this, event, window, cx| {
                this.click(&tile, FileUse::Open, event, window, cx);
            }));
        // The gap is outside the row, so a click on it opens nothing.
        div()
            .w_full()
            .when(!last, |this| this.pb(px(logic::TILE_GAP)))
            .child(row)
            .into_any_element()
    }

    /// The heading of files by `heading`, with their number once it is known.
    pub(super) fn render_file_heading(&self, heading: FileHeading, cx: &App) -> AnyElement {
        let id = format!("launcher-heading-{heading:?}");
        let name = super::file_heading_name(heading, &super::shown_locale(cx));
        let count = self.answer.count(&self.query, heading);
        let count = count.map(|count| i18n::count(count as u64));
        let label = match &count {
            Some(count) => format!("{name}, {count}"),
            None => name.clone(),
        };
        div()
            .debug_selector(|| id.clone())
            .id(SharedString::from(id.clone()))
            .role(Role::Heading)
            .aria_label(label)
            .flex()
            .w_full()
            .h(px(logic::HEADING_HEIGHT))
            .gap_2()
            .text_size(px(tokens::TEXT_BODY))
            .child(
                div()
                    .debug_selector(|| format!("{id}-name"))
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(name),
            )
            .children(count.map(|count| {
                div()
                    .debug_selector(|| format!("{id}-count"))
                    .flex_none()
                    .text_color(cx.theme().muted_foreground)
                    .child(count)
            }))
            .into_any_element()
    }

    /// The local day now, as [`times::today`] gives it.
    fn today(&self, cx: &App) -> i64 {
        times::today(self.model.read(cx).launcher.unix_now(), utc_offset)
    }

    /// Asks for the files of the typed text if it asks for any. The last answer stays until the
    /// new one is there, so its files that match this text too do not blink.
    pub(super) fn ask_files(&mut self, cx: &App) {
        if self.file_state == FileState::NotSetUp {
            // An old answer must not be matched with a new text.
            self.answer = FileAnswer::default();
            return;
        }
        if logic::asks_files(self.filter, &self.query) {
            // Untrimmed: the answer is known by its text too.
            let model = self.model.read(cx);
            self.answer.times = Times::at(model.launcher.unix_now(), utc_offset);
            let (spans, only) = (self.answer.times.spans(), self.answer.only.clone());
            self.answer.newest = model.ask_files(&self.query, spans, only);
        }
    }

    /// Shows the files of a new answer to the newest request; any other answer changes nothing.
    pub(super) fn follow_answer(&mut self, cx: &App) {
        let results = self.model.read(cx).file_results();
        if results.generation != self.answer.newest || Arc::ptr_eq(&results, &self.answer.results) {
            return;
        }
        self.answer.results = results;
        let tiles = logic::with_files_of(&self.tiles, self.fresh_tiles(cx));
        self.replace_tiles(tiles, cx);
    }

    /// Takes how far the file search is now; true when that changed. Then the state line is made
    /// again, and the files are asked for again unless some are shown. When a reading the user
    /// waited for ended, or the first one of a folder, they are asked for in any case: files may be
    /// new, and the answer that came with the first of several folders lacks those of the others.
    /// So they are on a new day when they stand under times.
    pub(super) fn follow_file_state(&mut self, cx: &App) -> bool {
        let model = self.model.read(cx);
        let (state, readings) = (model.file_state(cx), model.readings);
        let has_first_reading = model.has_first_reading();
        let changed = state != self.file_state;
        let line_changed = changed || has_first_reading != self.has_first_reading;
        let ended = readings != self.readings;
        (self.file_state, self.readings) = (state, readings);
        self.has_first_reading = has_first_reading;
        let is_file = |tile: &Tile| matches!(tile.kind, TileKind::File(_));
        let is_outdated = self.tiles.iter().any(|tile| tile.heading.is_some())
            && self.answer.times.today() != self.today(cx);
        if ended || is_outdated || changed && !self.tiles.iter().any(is_file) {
            self.ask_files(cx);
        }
        if line_changed {
            self.lay_out();
        }
        line_changed
    }
}

/// The button that shows the file of `tile`, whose row has `id`, in its folder. Not a tab stop:
/// the keyboard has a key for it.
fn reveal_button(id: &str, tile: &Tile, cx: &Context<LauncherSection>) -> Button {
    let id = format!("{id}-reveal");
    let label = t!("launcher.section.show_file_in_folder", file = tile.title);
    let tile = tile.clone();
    labelled_icon_button(SharedString::from(id.clone()), Lucide::FolderOpen, label)
        .debug_selector(|| id)
        .small()
        .size(px(REVEAL_SIZE))
        .flex_none()
        .tooltip(toolcrab_ui::tooltip::text(t!(
            "launcher.section.show_in_folder"
        )))
        .tab_stop(false)
        .on_click(cx.listener(move |this, event, window, cx| {
            // Else the row opens the file too.
            cx.stop_propagation();
            this.click(&tile, FileUse::Reveal, event, window, cx);
        }))
}
