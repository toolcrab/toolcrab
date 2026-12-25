//! The files in the section: when their search is asked, what its answers and its state change, how
//! a file's row looks, and how a file is opened or shown in its folder.

use std::ops::Range;
use std::path::PathBuf;
use std::sync::{Arc, Weak};

use futures::channel::oneshot;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, Context, ExternalDragPayload, FileDragPaths, FocusHandle,
    FontWeight, MouseButton, ObjectFit, Pixels, Point, RenderImage, Role, SharedString, WeakEntity,
    Window, div, img, phi, point, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Icon, IconName, Sizable, h_flex, v_flex};
use serde_json::json;
use toolcrab_platform::utc_offset;
use toolcrab_ui::{Lucide, Presentation, host, i18n, key, labelled_icon_button, t, tokens};

use super::logic::{
    self, Asked, ChosenMass, FileAnswer, FileHeading, FileState, FileText, Filter, Layout, Row,
    Tile, TileKind,
};
use super::strip::{self, Bar};
use super::times::{self, Name, Named, Period, Times};
use super::understand::literal;
use super::{
    CHIP_OUTLINE, CHIP_PADDING, LINE_ICON_SIZE, LINE_NAME_SIZE, LauncherModel, LauncherSection, Ran,
};
use crate::service::files::find::{Between, Only, Spans};
use crate::service::files::kind::FileKind;
use crate::service::files::search::{FileResults, FileRow, RecentFiles};
use crate::service::launcher::{FileOpening, OpenError};
use crate::{ID, LauncherSettings};

const KIND_ICON_SIZE: f32 = 24.0;
const CLOUD_SIZE: f32 = 16.0;
const REVEAL_SIZE: f32 = 28.0;
const FOLDER_LINE: f32 = 14.0;
const PANE_ICON_SIZE: f32 = 48.0;
const PANE_NAME_LINE: f32 = 18.0;
const PANE_NAME_LINES: usize = 2;
const DRAGGED_WIDTH: f32 = 240.0;
/// Wide enough to hit under a short name.
const BAR_MIN_WIDTH: f32 = 56.0;
/// Left and right of the name in the button of a bar.
const BAR_SIDE_PADDING: f32 = 8.0;
/// The coloured column, the same over any name: it fills the narrowest button.
const BAR_WIDTH: f32 = BAR_MIN_WIDTH - 2.0 * BAR_SIDE_PADDING;
/// A bar without matches is still a line.
const BAR_MIN_HEIGHT: f32 = 2.0;
const UNDERSTOOD_ICON_SIZE: f32 = 16.0;
const HIDE_RECENT: &str = "launcher-recent-hide";

/// What the user does with a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FileUse {
    Open,
    /// Show it in its folder.
    Reveal,
}

/// What a chip of what was understood stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Part {
    Kind,
    Time,
}

/// A chip for a kind or a time that was understood in the text of the field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct UnderstoodChip {
    part: Part,
    pub(super) id: &'static str,
    pub(super) icon: Option<Lucide>,
    pub(super) text: String,
    /// Whether the files are those of this kind or time now, or some of them.
    pub(super) is_in_force: bool,
}

impl UnderstoodChip {
    /// Its name for assistive technology and its tooltip, in `locale`: what its press does.
    pub(super) fn label(&self, locale: &str) -> String {
        let key = key!("launcher.section.files_in_name_instead");
        i18n::text_in(locale, key, &[("words", &self.text)])
    }
}

/// The file a drag carries.
struct DraggedFile {
    path: PathBuf,
    is_directory: bool,
    name: SharedString,
}

impl DraggedFile {
    /// What another app gets.
    fn payload(&self) -> ExternalDragPayload {
        ExternalDragPayload::Files(FileDragPaths::new([(self.path.clone(), self.is_directory)]))
    }
}

/// The picture of a drag: the name of the file.
pub(super) struct DraggedName {
    name: SharedString,
    /// Where in the row the pointer took it: gpui draws the picture from the row's corner.
    at: Point<Pixels>,
}

impl Render for DraggedName {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div().pl(self.at.x).pt(self.at.y).child(
            div()
                .max_w(px(DRAGGED_WIDTH))
                .truncate()
                .px_2()
                .py_1()
                .rounded(px(tokens::RADIUS_CONTROL))
                .bg(theme.popover)
                .border_1()
                .border_color(theme.border)
                .text_size(px(tokens::TEXT_SMALL))
                .text_color(theme.foreground)
                .child(self.name.clone()),
        )
    }
}

/// Ends `drag` if it lasts, and gives whether it did. One that the system owns goes on: gpui has no
/// active drag then.
pub(super) fn end_drag(drag: &WeakEntity<DraggedName>, window: &mut Window, cx: &mut App) -> bool {
    drag.is_upgradable() && cx.stop_active_drag(window)
}

impl LauncherModel {
    /// Asks for the files that match `text`; the number of the request (`FileSearch::ask_phrase`).
    pub fn ask_files(
        &self,
        text: &str,
        spans: &Spans,
        only: Option<Only>,
        kind: Option<FileKind>,
        between: Option<Between>,
        whole: Option<&str>,
    ) -> u64 {
        self.file_search
            .ask_phrase(text, spans, only, kind, between, whole)
    }

    /// The last answer that the observers were told of, which may be that to another section.
    pub fn file_results(&self) -> Arc<FileResults> {
        self.file_results.clone()
    }

    /// Asks for the files to go on with; the number of the request (`FileSearch::ask_recent`).
    pub fn ask_recent_files(&self) -> u64 {
        self.file_search.ask_recent()
    }

    /// The last answer to that, which may be that to another section.
    pub fn recent_files(&self) -> Arc<RecentFiles> {
        self.file_search.recent()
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

    /// The row of the file or the mass of files at `index`, the same in both layouts but for the
    /// sizes that match the apps beside it. `last`: no row follows.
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
        let id = format!("launcher-Files-{}", tile.key);
        let locale = super::shown_locale(cx);
        let now = self.model.read(cx).launcher.unix_now();
        let shown = FileText::of(&tile, file, self.answer.reason_of(&tile, now), &locale);
        let label = shown.label();
        let control = match tile.mass() {
            Some(_) => show_them_label(&label, &locale),
            None => label.clone(),
        };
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
                Icon::from(logic::row_icon(&tile, file))
                    .size(px(KIND_ICON_SIZE))
                    .text_color(theme.muted_foreground),
            );
        let whole = format!("{label}\n{}", file.folder);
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
                    .child(shown.name),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .h(px(FOLDER_LINE))
                    .line_height(px(FOLDER_LINE))
                    .text_size(px(tokens::TEXT_SMALL))
                    .text_color(theme.muted_foreground)
                    .children(shown.note.map(|note| {
                        div()
                            .debug_selector(|| format!("{id}-note"))
                            .flex_none()
                            .max_w_full()
                            .truncate()
                            .child(note)
                    }))
                    .child(
                        div()
                            .debug_selector(|| format!("{id}-folder"))
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(file.folder.clone()),
                    ),
            )
            .tooltip(move |window, cx| {
                Tooltip::new(toolcrab_ui::tooltip::text(&whole)).build(window, cx)
            });
        // Newer than the mark of the row.
        let is_in_cloud = index == self.selected && self.is_picture_in_cloud(cx);
        let has_cloud = is_in_cloud || file.is_cloud_only && tile.mass().is_none();
        let cloud = has_cloud.then(|| {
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
        let is_held = (self.guard).holds(&tile.key, cx.background_executor().now());
        let offer = logic::drag_offer(&tile, is_held).filter(|_| self.can_drag_out && !is_in_cloud);
        let dragged = offer.map(|(path, is_directory)| DraggedFile {
            path,
            is_directory,
            name: tile.title.clone().into(),
        });
        let section = cx.weak_entity();
        let row = h_flex()
            .debug_selector(|| id.clone())
            .id(SharedString::from(id.clone()))
            .role(Role::Button)
            .aria_label(control)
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
            }))
            .when_some(dragged, |this, dragged| {
                this.on_drag(dragged, move |dragged, at, _, cx| {
                    let name = dragged.name.clone();
                    let view = cx.new(|_| DraggedName { name, at });
                    let _ = section.update(cx, |section, _| section.drag = view.downgrade());
                    view
                })
                .external_drag_payload(|dragged: &DraggedFile, _, _| Some(dragged.payload()))
            });
        // The gap is outside the row, so a click on it opens nothing.
        div()
            .w_full()
            .when(!last, |this| this.pb(px(logic::TILE_GAP)))
            .child(row)
            .into_any_element()
    }

    /// The name of the file this section drags, or the system for it.
    #[cfg(test)]
    pub(super) fn dragged_name(&self, cx: &App) -> Option<SharedString> {
        Some(self.drag.upgrade()?.read(cx).name.clone())
    }

    /// Ends the drag of this section, which is no longer drawn. gpui keeps a drag for the whole
    /// app, and with its window gone no release of the button may reach another one.
    pub(super) fn leave_drag(&self, cx: &mut App) {
        if !self.drag.is_upgradable() {
            return;
        }
        // Any window will do: it is only drawn again.
        let is_seen = cx.windows().into_iter().any(|window| {
            let ended = window.update(cx, |_, window, cx| end_drag(&self.drag, window, cx));
            ended.is_ok()
        });
        if !is_seen {
            let drag = self.drag.clone();
            self.model.update(cx, |model, _| model.left_drag = drag);
        }
    }

    /// Ends what [`Self::leave_drag`] could not, for a section that opens.
    pub(super) fn end_old_drags(&self, window: &mut Window, cx: &mut App) {
        end_drag(&self.drag, window, cx);
        let left = self.model.read(cx).left_drag.clone();
        end_drag(&left, window, cx);
    }

    /// Lists the files of `only` alone, or of all times (within the stretch of time that the text
    /// names, if any), and no longer those of one mass, as a list the user asked for. Every row is
    /// held for a moment: others come under the pointer. The field gets the keyboard, as after a
    /// chip: the control that was pressed goes.
    pub(super) fn show_only(
        &mut self,
        only: Option<Period>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus_field(window, cx);
        // The way back from a mass leads to the time that was chosen before.
        let narrows = only.is_some() && only != self.answer.only;
        self.answer.only = only;
        self.answer.mass = None;
        match narrows {
            true => self.sort_narrowed(cx),
            false => self.sort(cx),
        }
        self.guard.hold_every(cx.background_executor().now());
        cx.notify();
    }

    /// Lists the files of the mass that `tile` is drawn as, each with its own row, as
    /// [`Self::show_only`] does those of a time; false when it is drawn as no mass.
    pub(super) fn spread(
        &mut self,
        tile: &Tile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let (TileKind::File(file), Some(mass)) = (&tile.kind, tile.mass()) else {
            return false;
        };
        self.focus_field(window, cx);
        self.answer.mass = Some(ChosenMass {
            key: mass.key.clone(),
            name: FileText::of(tile, file, None, &super::shown_locale(cx)).name,
            count: mass.count,
        });
        self.sort_narrowed(cx);
        self.guard.hold_every(cx.background_executor().now());
        cx.notify();
        true
    }

    /// The focus of the control in `heading`.
    fn heading_focus(&mut self, heading: FileHeading, cx: &App) -> FocusHandle {
        let known = self.heading_focus.iter().find(|(of, _)| *of == heading);
        if let Some((_, focus)) = known {
            return focus.clone();
        }
        let focus = cx.focus_handle();
        self.heading_focus.push((heading, focus.clone()));
        focus
    }

    /// Keeps the row whose heading, bar, chip or card has the keyboard built when it is scrolled out
    /// of view; when the heading or the card left the list, the field gets the keyboard. Else no key
    /// would reach the section. To be called after [`Self::follow_strip`] and
    /// [`Self::follow_understood_focus`], which see to a bar and a chip that went.
    pub(super) fn follow_row_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let headings = self.heading_focus.iter();
        let headings = headings.map(|(heading, focus)| (Row::FileHeading(*heading), focus));
        let bars = self.bar_focus.iter().map(|(_, focus)| (Row::Strip, focus));
        let chips = self.understood_focus.iter();
        let chips = chips.map(|focus| (Row::Understood, focus));
        let card = std::iter::once((self.card.row(), &self.card_focus));
        let focused = headings
            .chain(chips)
            .chain(bars)
            .chain(card)
            .find(|(_, focus)| focus.contains_focused(window, cx));
        let focused = focused.map(|(row, focus)| (row, focus.clone()));
        let place = focused.and_then(|(row, focus)| {
            let place = self.rows.keys().iter().position(|other| *other == row);
            if place.is_none() && matches!(row, Row::FileHeading(_) | Row::Card { .. }) {
                self.focus_field(window, cx);
            }
            Some((place?, focus))
        });
        self.rows.keep_focused(place);
    }

    /// The heading of files by `heading`, with their number once it is known. One of a time is a
    /// button that lists the files of that time alone; there it has the button back to all times,
    /// or to the whole stretch of time that the text names. That of a mass has the button back to
    /// what was listed before, that of the files to go on with the button that ends their offer.
    pub(super) fn render_file_heading(
        &mut self,
        heading: FileHeading,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = format!("launcher-heading-{heading:?}");
        let locale = super::shown_locale(cx);
        let name = match (heading, &self.answer.mass) {
            (FileHeading::Mass, Some(mass)) => mass.name.clone(),
            _ => super::file_heading_name(heading, &locale),
        };
        let count = self.answer.count(&self.asked.name, heading);
        let label = match count {
            Some(count) => numbered(&name, count),
            None => name.clone(),
        };
        let count = count.map(|count| i18n::count(count as u64));
        let content = div()
            .flex()
            .size_full()
            .gap_2()
            .text_size(px(tokens::TEXT_BODY))
            // A button sets one of its own.
            .line_height(phi())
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
            }));
        let focus = match heading {
            FileHeading::Best | FileHeading::Recent => None,
            FileHeading::Time(_) | FileHeading::Mass => Some(self.heading_focus(heading, cx)),
        };
        let narrows_to = match heading {
            FileHeading::Time(period) if self.answer.only.is_none() => Some(period),
            _ => None,
        };
        if let (Some(period), Some(focus)) = (narrows_to, &focus) {
            return Button::new(SharedString::from(id.clone()))
                .debug_selector(|| id)
                .ghost()
                .small()
                .w_full()
                .h(px(logic::HEADING_HEIGHT))
                .px_0()
                .accessibility_label(only_these_label(&label, &locale))
                .track_focus(focus)
                .tab_stop(true)
                .child(content)
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    // The second click of a double click may land on another control.
                    if event.click_count() <= 1 {
                        this.show_only(Some(period), window, cx);
                    }
                }))
                .into_any_element();
        }
        let is_mass = heading == FileHeading::Mass;
        let back = focus.map(|focus| {
            let id = match is_mass {
                true => "launcher-files-back",
                false => "launcher-all-times",
            };
            let label = self.way_back_label(&locale);
            labelled_icon_button(id, Lucide::ArrowLeft, label.clone())
                .debug_selector(|| id.into())
                .flex_none()
                .tooltip(toolcrab_ui::tooltip::text(label))
                .track_focus(&focus)
                .tab_stop(true)
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    if event.click_count() <= 1 {
                        let only = this.answer.only.filter(|_| is_mass);
                        this.show_only(only, window, cx);
                    }
                }))
        });
        let hide = (heading == FileHeading::Recent).then(|| self.render_hide_recent(&locale, cx));
        h_flex()
            .debug_selector(|| id.clone())
            .w_full()
            .h(px(logic::HEADING_HEIGHT))
            .gap_1()
            .children(back)
            .child(
                div()
                    .id(SharedString::from(id))
                    .role(Role::Heading)
                    .aria_label(label)
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(content),
            )
            .children(hide)
            .into_any_element()
    }

    /// The name of the control that leads back from the files of one mass or time.
    pub(super) fn way_back_label(&self, locale: &str) -> String {
        match self.answer.mass.is_some() || self.answer.between.is_some() {
            true => back_label(locale),
            false => all_times_label(locale),
        }
    }

    /// The button that turns the setting `launcher.recent` off.
    fn render_hide_recent(&mut self, locale: &str, cx: &Context<Self>) -> Button {
        let label = hide_recent_label(locale);
        let focus = self.heading_focus(FileHeading::Recent, cx);
        let view = cx.weak_entity();
        labelled_icon_button(HIDE_RECENT, IconName::EyeOff, label.clone())
            .debug_selector(|| HIDE_RECENT.into())
            .flex_none()
            .tooltip(toolcrab_ui::tooltip::text(label))
            .track_focus(&focus)
            .tab_stop(true)
            .on_click(move |event: &ClickEvent, window, cx| {
                if event.click_count() > 1 {
                    return;
                }
                // Stored outside of an update of the view: the host may look at any section.
                host::store("launcher.recent", json!(false), cx);
                // The draw after a stored setting takes the files away.
                let _ = view.update(cx, |this, cx| this.focus_field(window, cx));
            })
    }

    /// Whether the row of what was understood in the text has its room above the list, where files
    /// alone are listed. Among all matches it is a row of the list (`Row::Understood`).
    pub(super) fn has_understood(&self) -> bool {
        self.filter == Filter::Files && logic::shows_understood(&self.asked, self.file_state)
    }

    /// The chips of what was understood, in the order of their words in the text. None is in force
    /// while the whole text is taken for a name.
    pub(super) fn understood_chips(&self, locale: &str) -> Vec<UnderstoodChip> {
        let is_phrase = !self.asked.is_whole;
        let kind = self.asked.kind.as_ref().map(|kind| {
            let chip = UnderstoodChip {
                part: Part::Kind,
                id: "launcher-understood-kind",
                icon: Some(logic::kind_icon(kind.value)),
                text: self.query[kind.range.clone()].to_string(),
                is_in_force: is_phrase,
            };
            (kind.range.start, chip)
        });
        let time = self.asked.time.as_ref().map(|time| {
            let Named { name, between } = time.value;
            let only = self.answer.only.map(Name::Period);
            let is_chosen = only == Some(name) && self.answer.mass.is_none();
            let text = match name {
                Name::Period(period) => super::file_heading_name(FileHeading::Time(period), locale),
                Name::Days { first, last } => times::days_text(first, last),
            };
            let chip = UnderstoodChip {
                part: Part::Time,
                id: "launcher-understood-time",
                icon: None,
                text,
                // Whatever is chosen, it is a part of the whole stretch.
                is_in_force: is_phrase && (between.is_some() || is_chosen),
            };
            (time.range.start, chip)
        });
        let mut chips: Vec<_> = kind.into_iter().chain(time).collect();
        chips.sort_by_key(|(start, _)| *start);
        chips.into_iter().map(|(_, chip)| chip).collect()
    }

    /// The row of what was understood in the text: always one row, its chips cut.
    pub(super) fn render_understood(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let locale = super::shown_locale(cx);
        let name = i18n::text_in(&locale, key!("launcher.section.files_understood"), &[]);
        let chips = self.understood_chips(&locale);
        let chips = chips.into_iter().map(|chip| {
            let focus = &self.understood_focus[chip.part as usize];
            render_chip(chip, focus, &locale, cx)
        });
        h_flex()
            .debug_selector(|| "launcher-understood".into())
            .id("launcher-understood")
            .role(Role::Group)
            .aria_label(name.clone())
            .flex_none()
            .w_full()
            .h(px(logic::CHIP_HEIGHT))
            .gap(px(tokens::GAP))
            .child(
                div()
                    .debug_selector(|| "launcher-understood-name".into())
                    .flex_none()
                    .whitespace_nowrap()
                    .text_size(px(tokens::TEXT_BODY))
                    .text_color(cx.theme().muted_foreground)
                    .child(name),
            )
            .children(chips)
    }

    /// The bytes of `query` that said `part`, if it is understood.
    fn understood_range(&self, part: Part) -> Option<Range<usize>> {
        match part {
            Part::Kind => self.asked.kind.as_ref().map(|kind| kind.range.clone()),
            Part::Time => self.asked.time.as_ref().map(|time| time.range.clone()),
        }
    }

    /// Takes the words that said `part` for a name: they get quotes in the field. The field gets
    /// the keyboard and every row is held, as in [`Self::show_only`]. Nothing while an input method
    /// composes text in the field.
    pub(super) fn take_as_name(&mut self, part: Part, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_composing(window, cx) {
            return;
        }
        // The chip may be drawn from before the text changed.
        let Some(range) = self.understood_range(part) else {
            return;
        };
        self.focus_field(window, cx);
        self.end_phrase(cx);
        self.replace_text(literal(&self.query, range), window, cx);
        self.guard.hold_every(cx.background_executor().now());
    }

    /// When the chip with the keyboard went, the field gets it: else no key would reach the
    /// section.
    pub(super) fn follow_understood_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        let has_row = self.has_understood() || self.rows.keys().contains(&Row::Understood);
        let is_lost = [Part::Kind, Part::Time].into_iter().any(|part| {
            let is_drawn = has_row && self.understood_range(part).is_some();
            !is_drawn && self.understood_focus[part as usize].is_focused(window)
        });
        if is_lost {
            self.focus_field(window, cx);
        }
    }

    /// Whether the strip of times has its room above the list: never by what an answer holds, so
    /// that none moves the list.
    pub(super) fn has_strip(&self) -> bool {
        matches!(self.file_state, FileState::Reading | FileState::Ready)
            && strip::shows_strip(&self.asked)
    }

    /// Scrolls the strip back to the newest time.
    pub(super) fn strip_to_start(&mut self) {
        self.strip_scroll.set_offset(point(px(0.0), px(0.0)));
        (self.focused_bar, self.focused_bar_index, self.chosen_bar) = (None, None, None);
    }

    /// Follows the bars of the strip, above the list or in it ([`Self::follow_bars`]). To be called
    /// before [`Self::render_strip`] in each frame.
    pub(super) fn follow_strip(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let bars = match self.has_strip() || self.rows.keys().contains(&Row::Strip) {
            true => strip::bars(&self.answer, &self.asked),
            false => Vec::new(),
        };
        self.follow_bars(&bars, window, cx);
    }

    /// The strip of times, with a bar for each time that has matches. As a row of the list it leaves
    /// a vertical turn of the wheel to the list.
    pub(super) fn render_strip(&self, cx: &Context<Self>) -> AnyElement {
        let locale = super::shown_locale(cx);
        let bars = strip::bars(&self.answer, &self.asked);
        let bars = bars.iter().zip(&self.bar_focus);
        let bars = bars.map(|(bar, (_, focus))| render_bar(bar, focus, &locale, cx));
        h_flex()
            .debug_selector(|| "launcher-strip".into())
            .id("launcher-strip")
            .flex_none()
            .w_full()
            .h(px(logic::STRIP_HEIGHT))
            .gap_1()
            .overflow_x_scroll()
            .when(!self.has_strip(), |strip| strip.restrict_scroll_to_axis())
            .track_scroll(&self.strip_scroll)
            .children(bars)
            .into_any_element()
    }

    /// Whether the pane of the selected file has its room beside the list: never by what an answer
    /// holds or what is selected, so that neither moves the list.
    pub(super) fn has_pane(&self) -> bool {
        self.presentation == Presentation::Centre
            && self.filter == Filter::Files
            && matches!(self.file_state, FileState::Reading | FileState::Ready)
    }

    /// The icon and the text of the pane; `None` while no file is selected.
    pub(super) fn pane_content(&self, cx: &App) -> Option<(Lucide, FileText)> {
        let tile = self.tiles.get(self.selected)?;
        let TileKind::File(file) = &tile.kind else {
            return None;
        };
        let locale = super::shown_locale(cx);
        let mut text = FileText::in_pane(tile, file, utc_offset, &locale);
        if self.is_picture_in_cloud(cx) {
            let key = key!("launcher.section.in_cloud");
            text.note = Some(i18n::text_in(&locale, key, &[]));
        }
        Some((logic::row_icon(tile, file), text))
    }

    /// The pane of the selected file, with `picture` in place of its icon. Each part keeps its
    /// place whatever is selected. It has no role and no label: assistive tools read the row, and
    /// would read the file twice.
    pub(super) fn render_pane(
        &self,
        picture: Option<Arc<RenderImage>>,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let (icon, text) = self.pane_content(cx).unzip();
        let (name, note) = text.map(|text| (text.name, text.note)).unzip();
        let icon = icon.filter(|_| picture.is_none()).map(|icon| {
            div().debug_selector(|| "launcher-pane-icon".into()).child(
                Icon::from(icon)
                    .size(px(PANE_ICON_SIZE))
                    .text_color(theme.muted_foreground),
            )
        });
        let picture = picture.map(|picture| {
            img(picture)
                .debug_selector(|| "launcher-pane-image".into())
                .size_full()
                .object_fit(ObjectFit::Contain)
        });
        let picture = h_flex()
            .debug_selector(|| "launcher-pane-picture".into())
            .w_full()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .justify_center()
            .children(icon)
            .children(picture);
        let whole = name.clone();
        let name = div()
            .debug_selector(|| "launcher-pane-name".into())
            .id("launcher-pane-name")
            .flex_none()
            .h(px(PANE_NAME_LINES as f32 * PANE_NAME_LINE))
            .line_height(px(PANE_NAME_LINE))
            .text_size(px(tokens::TEXT_BODY))
            .overflow_hidden()
            .children(name.map(|name| {
                div()
                    .debug_selector(|| "launcher-pane-name-text".into())
                    .line_clamp(PANE_NAME_LINES)
                    .text_ellipsis()
                    .child(name)
            }))
            .when_some(whole, |this, whole| {
                this.tooltip(move |window, cx| {
                    Tooltip::new(toolcrab_ui::tooltip::text(&whole)).build(window, cx)
                })
            });
        let note = div()
            .debug_selector(|| "launcher-pane-note".into())
            .flex_none()
            .h(px(FOLDER_LINE))
            .line_height(px(FOLDER_LINE))
            .text_size(px(tokens::TEXT_SMALL))
            .text_color(theme.muted_foreground)
            .truncate()
            .children(note.flatten());
        v_flex()
            .debug_selector(|| "launcher-pane".into())
            .flex_none()
            .w(px(logic::PANE_WIDTH))
            .min_h_0()
            .gap(px(tokens::GAP))
            .child(picture)
            .child(name)
            .child(note)
    }

    /// Gives each of `bars` its focus, and scrolls into view the one with the keyboard or, while
    /// none has it, the chosen one, when it became that or a new answer gave it another index.
    /// It scrolls to none when the keyboard leaves: a press on a bar takes it to the field, and a
    /// bar that moved before the release would get no click. When the bar with the keyboard went,
    /// the field gets it: else no key would reach the section.
    fn follow_bars(&mut self, bars: &[Bar], window: &mut Window, cx: &mut Context<Self>) {
        let mut known = std::mem::take(&mut self.bar_focus);
        let focused = known.iter().find(|(_, focus)| focus.is_focused(window));
        let focused = focused.map(|(period, _)| *period);
        let place = |period: Period| bars.iter().position(|bar| bar.period == period);
        if focused.is_some_and(|period| place(period).is_none()) {
            self.focus_field(window, cx);
        }
        self.bar_focus.extend(bars.iter().map(|bar| {
            match known.iter().position(|(period, _)| *period == bar.period) {
                Some(index) => known.swap_remove(index),
                None => (bar.period, cx.focus_handle()),
            }
        }));
        let chosen = bars.iter().position(|bar| bar.is_chosen);
        let chosen = chosen.map(|index| (bars[index].period, index));
        let focused = focused.filter(|period| place(*period).is_some());
        let focused_index = focused.and_then(place);
        let got_keyboard = focused_index
            .filter(|_| (focused, focused_index) != (self.focused_bar, self.focused_bar_index));
        let got_chosen = chosen.filter(|_| focused.is_none() && chosen != self.chosen_bar);
        let got_chosen = got_chosen.map(|(_, index)| index);
        (self.focused_bar, self.focused_bar_index) = (focused, focused_index);
        self.chosen_bar = chosen;
        if let Some(index) = got_keyboard.or(got_chosen) {
            self.strip_scroll.scroll_to_item(index);
        }
    }

    /// The local day now, as [`times::today`] gives it.
    fn today(&self, cx: &App) -> i64 {
        times::today(self.model.read(cx).launcher.unix_now(), utc_offset)
    }

    /// Asks for the files that the field asks for, if any, or for those to go on with where
    /// they are listed. The last answer stays until the new one is there, so its files that match
    /// this text too do not blink. Every request goes out from here, so here the kind and the
    /// stretch of time that the text names become the wanted ones. Unless the user chose a time or
    /// a mass, a phrase is asked for with its whole text to fall back on, also while that is taken
    /// for a name: there may be files for the phrase by now.
    pub(super) fn ask_files(&mut self, cx: &App) {
        self.follow_offer(cx);
        self.asked_index = self.model.read(cx).index.clone();
        let times = Times::at(self.model.read(cx).launcher.unix_now(), utc_offset);
        // On another day the same words, and the same name of a period, mean another time.
        let is_same_day = times.today() == self.answer.times.today();
        let is_not_set_up = self.file_state == FileState::NotSetUp;
        let is_whole = self.asked.is_whole;
        let phrase = match is_same_day && !is_whole {
            true => self.asked.clone(),
            false => Asked::new(self.filter, &self.query, &times),
        };
        self.asked = phrase.clone();
        if is_whole && phrase.is_phrase() && !is_not_set_up {
            self.asked.take_whole();
        }
        let (kind, between) = (self.asked.wanted_kind(), self.asked.wanted_between());
        if is_not_set_up {
            // An old answer must not be matched with a new text.
            self.answer = FileAnswer {
                kind,
                between,
                ..FileAnswer::default()
            };
            return;
        }
        (self.answer.kind, self.answer.between) = (kind, between);
        let asked = &self.asked;
        if asked.asks_files() {
            // Untrimmed: the answer is known by its text too.
            let model = self.model.read(cx);
            // Without a search a chosen time would only show its heading, over no file.
            let answers = matches!(self.file_state, FileState::Reading | FileState::Ready);
            let only = self.answer.only.filter(|_| is_same_day && answers);
            self.answer.only = only.filter(|period| times.span(*period).is_some());
            self.answer.mass = self.answer.mass.take().filter(|_| is_same_day);
            self.answer.times = times;
            let answer = &self.answer;
            let (spans, wanted) = (answer.times.spans(), answer.wanted());
            let is_own_choice = answer.mass.is_some()
                || answer.only.is_some() && answer.only != asked.wanted_period();
            self.answer.newest = if is_own_choice || !phrase.is_phrase() {
                model.ask_files(&asked.name, spans, wanted, kind, between, None)
            } else {
                let only = match asked.is_whole {
                    true => (phrase.wanted_period())
                        .and_then(|period| answer.times.span(period))
                        .map(Only::Span),
                    false => wanted,
                };
                let (kind, between) = (phrase.wanted_kind(), phrase.wanted_between());
                let whole = Some(&*phrase.text);
                model.ask_files(&phrase.name, spans, only, kind, between, whole)
            };
        } else if self.wants_recent() {
            let model = self.model.read(cx);
            self.newest_recent = model.ask_recent_files();
        }
    }

    fn wants_recent(&self) -> bool {
        self.offers_recent && self.asked.lists_recent()
    }

    /// Takes whether files to go on with may be offered now, and lets go of those held when they
    /// may not; true when that changed. The tiles stay as they are.
    fn follow_offer(&mut self, cx: &App) -> bool {
        let answers = matches!(self.file_state, FileState::Reading | FileState::Ready);
        let offers = answers && host::section::<LauncherSettings>(cx, ID).recent;
        if !offers {
            self.answer.recent = Arc::default();
        }
        std::mem::replace(&mut self.offers_recent, offers) != offers
    }

    /// Shows the files of a new answer to the newest request, also when a file was only taken out of
    /// it; any other answer changes nothing. That for the files to go on with may be for a newer
    /// request of another section, which took the place of this one's: it is the same for all.
    pub(super) fn follow_answer(&mut self, cx: &App) {
        let model = self.model.read(cx);
        let (results, recent) = (model.file_results(), model.recent_files());
        let has_results = results.generation == self.answer.newest
            && !Arc::ptr_eq(&results, &self.answer.results);
        let has_recent = self.wants_recent()
            && recent.generation >= self.newest_recent
            && !Arc::ptr_eq(&recent, &self.answer.recent);
        if has_results {
            let is_same = results.generation == self.answer.results.generation;
            let has_lost_all = is_same && results.rows.is_empty();
            self.answer.results = results;
            self.follow_meaning();
            // The last file turned out to be gone: the text taken the other way may find some.
            if has_lost_all && self.asked.is_phrase() {
                self.ask_files(cx);
            }
        }
        if has_recent {
            self.newest_recent = recent.generation;
            self.answer.recent = recent;
        }
        if !has_results && !has_recent {
            return;
        }
        let tiles = logic::with_files_of(&self.tiles, self.fresh_tiles(cx));
        self.replace_tiles(tiles, cx);
    }

    /// Takes the text as the answer to the newest request does: for a phrase, or all of it for a
    /// name. The kind and the time that are wanted follow.
    fn follow_meaning(&mut self) {
        let results = &self.answer.results;
        if results.is_whole && !self.asked.is_whole {
            self.asked.take_whole();
        } else if self.asked.is_whole && results.text != self.asked.name {
            self.asked = Asked::new(self.filter, &self.query, &self.answer.times);
        } else {
            return;
        }
        let (asked, answer) = (&self.asked, &mut self.answer);
        (answer.kind, answer.between) = (asked.wanted_kind(), asked.wanted_between());
        let period = asked.wanted_period();
        answer.only = period.filter(|period| answer.times.span(*period).is_some());
    }

    /// Takes how far the file search is now, and whether files to go on with may be offered; true
    /// when that changed a line or took those files away. Then the state line is made again, and
    /// the files are asked for again unless some are shown. When a reading the user waited for
    /// ended, or the first one of a folder, those of a text are asked for in any case: files may be
    /// new, and the answer that came with the first of several folders lacks those of the others.
    /// All are asked for again with each new index, also after a reading that nothing shows or
    /// without a folder that was removed, and when the request of another section overtook this
    /// one's. Files are asked for too on a new day when they stand
    /// under times or the text names a stretch of time, when the search was turned off while those
    /// of one time or one mass were listed, which both lead back to all times or to that stretch,
    /// and when files to go on with may be offered again.
    pub(super) fn follow_file_state(&mut self, cx: &App) -> bool {
        let model = self.model.read(cx);
        let (state, readings) = (model.file_state(cx), model.readings);
        let has_first_reading = model.has_first_reading();
        let changed = state != self.file_state;
        let has_looked = self.is_looking_again && !model.is_looking_again;
        self.is_looking_again &= !has_looked;
        let line_changed = changed || has_looked || has_first_reading != self.has_first_reading;
        let ended = readings != self.readings;
        (self.file_state, self.readings) = (state, readings);
        self.has_first_reading = has_first_reading;
        let offer_changed = self.follow_offer(cx);
        let is_recent = |tile: &Tile| tile.heading == Some(FileHeading::Recent);
        let is_withdrawn = !self.offers_recent && self.tiles.iter().any(is_recent);
        let is_file = |tile: &Tile| matches!(tile.kind, TileKind::File(_));
        let had_mass = self.answer.mass.is_some();
        let answers = matches!(state, FileState::Reading | FileState::Ready);
        // Without a search such a list is asked for anew once there is one.
        let is_of_stretch = answers && self.answer.between.is_some();
        let is_by_time = had_mass
            || is_of_stretch
            || self.answer.only.is_some()
            || (self.tiles.iter().filter_map(|tile| tile.heading))
                .any(|heading| heading != FileHeading::Recent);
        let is_outdated = is_by_time && self.answer.times.today() != self.today(cx);
        let is_off = !answers && (had_mass || self.answer.only.is_some());
        if is_off {
            (self.answer.only, self.answer.mass) = (None, None);
        }
        let is_new_index = !Weak::ptr_eq(&self.model.read(cx).index, &self.asked_index);
        let is_new = match self.wants_recent() {
            true => is_new_index,
            false => ended || answers && self.asked.asks_files() && is_new_index,
        };
        let is_overtaken = answers && self.asked.asks_files() && self.is_overtaken(cx);
        let is_offered = offer_changed && self.wants_recent();
        let is_without = changed && !self.tiles.iter().any(is_file);
        if is_new || is_overtaken || is_outdated || is_off || is_offered || is_without {
            self.ask_files(cx);
        }
        if had_mass && self.answer.mass.is_none() {
            // The heading of the old tiles has lost its name.
            self.replace_tiles(self.fresh_tiles(cx), cx);
        } else if is_withdrawn {
            let tiles = logic::with_files_of(&self.tiles, self.fresh_tiles(cx));
            self.replace_tiles(tiles, cx);
        } else if line_changed || is_outdated {
            self.lay_out();
        }
        line_changed || is_withdrawn
    }

    /// Whether the newest request for the files of a text gets no answer any more: a later one, of
    /// another section, was answered. That section was told of it at the same time and holds it, so
    /// the two do not take turns.
    fn is_overtaken(&self, cx: &App) -> bool {
        let newest = self.answer.newest;
        self.answer.results.generation != newest
            && self.model.read(cx).file_results().generation > newest
    }

    /// Whether the answer for the text lists no file, or for a phrase only those with all of it in
    /// the name, and the folders were not looked at again for that yet. Not while a reading the
    /// user waits for runs, which may bring files itself.
    pub(super) fn wants_look(&self) -> bool {
        let answer = &self.answer;
        let is_fallback = self.asked.is_whole && answer.only.is_none() && answer.mass.is_none();
        self.looked_at.is_none()
            && self.file_state == FileState::Ready
            && !self.has_first_reading
            && self.asked.asks_files()
            && answer.is_for(&self.asked.name)
            && (is_fallback || !self.tiles.iter().any(Tile::is_file))
    }

    /// Has the folders looked at again when [`Self::wants_look`]; true when the line changed.
    pub(super) fn look_again(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.wants_look() {
            return false;
        }
        self.looked_at = Some(cx.background_executor().now());
        self.is_looking_again = self.model.update(cx, |model, _| model.look_again());
        if !self.is_looking_again {
            self.lay_out();
        }
        !self.is_looking_again
    }
}

/// The name of a heading with its number, for assistive technology.
pub(super) fn numbered(name: &str, count: usize) -> String {
    format!("{name}, {}", i18n::count(count as u64))
}

/// The name of a heading of time as a control, in `locale`; `heading` is its name with its number.
pub(super) fn only_these_label(heading: &str, locale: &str) -> String {
    let key = key!("launcher.section.files_only_these");
    i18n::text_in(locale, key, &[("heading", &heading)])
}

/// The tooltip of the control that lists all times again, and its name for assistive technology.
pub(super) fn all_times_label(locale: &str) -> String {
    i18n::text_in(locale, key!("launcher.section.files_all_times"), &[])
}

/// The name of the row of a mass as a control, in `locale`; `row` is its name with its number.
pub(super) fn show_them_label(row: &str, locale: &str) -> String {
    let key = key!("launcher.section.files_show_them");
    i18n::text_in(locale, key, &[("name", &row)])
}

/// The tooltip of the control that ends the list of a mass, and its name for assistive technology.
pub(super) fn back_label(locale: &str) -> String {
    i18n::text_in(locale, key!("launcher.section.files_back"), &[])
}

/// The tooltip of the control that ends the offer of files to go on with, and its name for assistive
/// technology.
pub(super) fn hide_recent_label(locale: &str) -> String {
    i18n::text_in(locale, key!("launcher.section.files_recent_hide"), &[])
}

/// The button of `chip`, filled while it is in force and outlined otherwise, as wide in both: it
/// takes the words for a name.
fn render_chip(
    chip: UnderstoodChip,
    focus: &FocusHandle,
    locale: &str,
    cx: &Context<LauncherSection>,
) -> Button {
    let label = chip.label(locale);
    let UnderstoodChip {
        part,
        id,
        icon,
        text,
        is_in_force,
    } = chip;
    let icon = icon.map(|icon| Icon::from(icon).size(px(UNDERSTOOD_ICON_SIZE)).flex_none());
    let text = div()
        .debug_selector(|| match is_in_force {
            true => format!("{id}-filled"),
            false => format!("{id}-outlined"),
        })
        .min_w_0()
        .truncate()
        .child(text);
    let button = Button::new(id)
        .debug_selector(|| id.into())
        .large()
        .h(px(logic::CHIP_HEIGHT))
        .min_w_0()
        .flex_shrink(1.0)
        .accessibility_label(label.clone())
        .tooltip(toolcrab_ui::tooltip::text(label))
        .track_focus(focus)
        .tab_stop(true)
        .children(icon)
        .child(text)
        .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
            // The second click of a double click may land on the chip that took the place.
            if event.click_count() <= 1 {
                this.take_as_name(part, window, cx);
            }
        }));
    match is_in_force {
        true => button.primary().px(px(CHIP_PADDING + CHIP_OUTLINE)),
        false => button.outline().px(px(CHIP_PADDING)),
    }
}

/// The button of `bar`, as wide as its name needs: it lists the files of its time alone, the chosen
/// one those of all times again, or of the whole stretch of time that the text names.
fn render_bar(
    bar: &Bar,
    focus: &FocusHandle,
    locale: &str,
    cx: &Context<LauncherSection>,
) -> Button {
    let id = format!("launcher-strip-{:?}", bar.period);
    let name = bar.name(locale);
    let tooltip = toolcrab_ui::tooltip::text(numbered(&name, bar.count));
    let only = (!bar.is_chosen).then_some(bar.period);
    let theme = cx.theme();
    let (color, name_color, state) = match bar.is_chosen {
        true => (theme.primary, theme.foreground, "chosen"),
        false => (theme.muted_foreground, theme.muted_foreground, "bar"),
    };
    let content = v_flex()
        .w_full()
        .gap(px(logic::BAR_GAP))
        .child(
            v_flex()
                .h(px(logic::BAR_HEIGHT))
                .justify_end()
                .items_center()
                .child(
                    div()
                        .debug_selector(|| format!("{id}-{state}"))
                        .w(px(BAR_WIDTH))
                        .h(px((bar.height * logic::BAR_HEIGHT).max(BAR_MIN_HEIGHT)))
                        .rounded_t(px(2.0))
                        .bg(color),
                ),
        )
        .child(
            div()
                .debug_selector(|| format!("{id}-name"))
                .h(px(logic::BAR_NAME_LINE))
                .line_height(px(logic::BAR_NAME_LINE))
                .text_size(px(tokens::TEXT_SMALL))
                .text_color(name_color)
                .text_center()
                .child(name),
        );
    Button::new(SharedString::from(id.clone()))
        .debug_selector(|| id)
        .ghost()
        .min_w(px(BAR_MIN_WIDTH))
        .h(px(logic::STRIP_HEIGHT))
        .px(px(BAR_SIDE_PADDING))
        .accessibility_label(bar.spoken_name(locale))
        .toggled(bar.is_chosen)
        .tooltip(tooltip)
        .track_focus(focus)
        .tab_stop(true)
        .child(content)
        .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
            // The second click of a double click may land on another control.
            if event.click_count() <= 1 {
                this.show_only(only, window, cx);
            }
        }))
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
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, window, cx| {
                // Else a press that moves drags the row too. The section does not see it then.
                cx.stop_propagation();
                this.focus_field(window, cx);
            }),
        )
        .on_click(cx.listener(move |this, event, window, cx| {
            // Else the row opens the file too.
            cx.stop_propagation();
            this.click(&tile, FileUse::Reveal, event, window, cx);
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_app_gets_the_one_path_of_the_drag() {
        for is_directory in [false, true] {
            let dragged = DraggedFile {
                path: "/d/report".into(),
                is_directory,
                name: "report".into(),
            };
            let ExternalDragPayload::Files(paths) = dragged.payload();
            assert_eq!(paths.entries(), [("/d/report".into(), is_directory)]);
        }
    }
}
