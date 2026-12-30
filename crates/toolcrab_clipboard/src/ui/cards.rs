//! The clipboard in the island: the search field over one horizontal row of cards (text, image or
//! files on top, meta and actions at the bottom), and a large preview of an image or file card the
//! pointer rests on. The popover keeps its list ([`super::ClipboardSection`]).

use std::collections::{BTreeSet, HashMap};
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use gpui::prelude::*;
use gpui::{
    App, Context, Entity, ImageSource, ObjectFit, ScrollDelta, ScrollEvent, ScrollHandle,
    SharedString, StyledImage, Subscription, Task, Window, div, img, linear_color_stop,
    linear_gradient, point, px,
};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::{ActiveTheme, Disableable, IconName, Sizable, h_flex, v_flex};
use toolcrab_ui::clicks::{OnEachClick, OnFirstClick};
use toolcrab_ui::{CloseSection, DebugLog, Lucide, Section, icon_button, t, tokens};

use super::apps_logic::banner_height;
use super::cards_logic::card_lines_styled;
use super::cards_logic::{
    CardContent, FileChecks, FilePreview, Glide, ISLAND_WIDTH, PREVIEW_INSET, PreviewTimer,
    THUMBNAIL_CAP, THUMBNAIL_HEIGHT, THUMBNAIL_WIDTH, ThumbnailKey, badge, built_cards, can_page,
    card_content, card_picture_box, card_picture_size, card_under, click_hint, edge_fades,
    file_key, file_preview, has_stale_index, island_height, max_scroll, notch_step, open_target,
    open_tooltip, page_size, pixel_size, placeholder_bars, png_size, preview_size, scroll_to_show,
    shown_cards, step_target, thumbnail_file,
};
use super::paste::{plain_tooltip, shows_plain_button};
use super::row::relative_time;
use super::secret_logic::{ContentLook, content_look};
use super::selection::{self, Selection};
use super::{
    Choice, ClipboardModel, CopyNth, CopySelected, CopySelectedPlain, DeleteSelected, Dismiss,
    Dispatch, SelectNext, SelectPrevious, TogglePinSelected, app_badge, banner_bar, choose,
    command, delete_click, delete_tooltip, entry_look, likely_buttons, likely_label, pin_tooltip,
    placeholder_bar, privacy_button, reveal_button, row_click, rule_button, set_placeholder,
    unix_now,
};
use crate::service::formatting::{Span, Style, spans_from_html};
use crate::service::{AppRule, Entry, EntryKind};

/// The text a formatted entry shows (and pastes as plain text).
fn plain_text(entry: &Entry) -> Option<&str> {
    match &entry.kind {
        EntryKind::Text { text } => Some(text),
        EntryKind::Link { url } => Some(url),
        _ => None,
    }
}

/// How a basic style looks on a card: weight, slant, lines; a link in the theme's link colour
/// and underlined. Code needs nothing: the card text is monospace already.
fn highlight(style: Style, link_color: gpui::Hsla) -> gpui::HighlightStyle {
    let line = || gpui::UnderlineStyle {
        thickness: px(1.0),
        color: None,
        wavy: false,
    };
    gpui::HighlightStyle {
        color: style.link.then_some(link_color),
        font_weight: style.bold.then_some(gpui::FontWeight::BOLD),
        font_style: style.italic.then_some(gpui::FontStyle::Italic),
        underline: (style.underline || style.link).then(line),
        strikethrough: style.strike.then(|| gpui::StrikethroughStyle {
            thickness: px(1.0),
            color: None,
        }),
        ..Default::default()
    }
}

pub(super) const CONTEXT: &str = "ClipboardCards";

/// The clipboard's section for the island.
pub fn island_section(
    model: Entity<ClipboardModel>,
    dispatch: Dispatch,
    close: CloseSection,
    debug: Option<DebugLog>,
    window: &mut Window,
    cx: &mut App,
) -> Section {
    let view = cx.new(|cx| ClipboardCards::new(model, dispatch, close, debug, window, cx));
    let height_view = view.clone();
    let focus_view = view.clone();
    Section {
        id: "clipboard",
        title_key: toolcrab_ui::key!("clipboard.section.title"),
        icon: Lucide::Clipboard.into(),
        view: view.into(),
        height: Rc::new(move |cx| height_view.read(cx).height(cx)),
        focus: Rc::new(move |window, cx| {
            let search = focus_view.read(cx).search.clone();
            search.update(cx, |state, cx| state.focus(window, cx));
        }),
        preferred_width: Some(ISLAND_WIDTH),
    }
}

/// The debug line of a scroll event: `scroll dx … dy … (lines|pixels)`.
fn scroll_line(delta: &ScrollDelta) -> String {
    match delta {
        ScrollDelta::Pixels(point) => format!(
            "scroll dx {:.1} dy {:.1} (pixels)",
            point.x.as_f32(),
            point.y.as_f32()
        ),
        ScrollDelta::Lines(point) => format!("scroll dx {:.2} dy {:.2} (lines)", point.x, point.y),
    }
}

pub struct ClipboardCards {
    model: Entity<ClipboardModel>,
    dispatch: Dispatch,
    close: CloseSection,
    /// Logs each scroll event that reaches the row (`TOOLCRAB_DEBUG_ISLAND=1`).
    debug: Option<DebugLog>,
    search: Entity<InputState>,
    /// The search field's placeholder as last set, set again when the language changes.
    placeholder: String,
    query: String,
    /// The model's indexes of the cards, left to right ([`shown_cards`]); made again when the
    /// entries or the query change.
    shown: Vec<usize>,
    selection: Selection,
    scroll: ScrollHandle,
    /// The row's eased move to a card edge, while one runs.
    glide: Option<Glide>,
    preview: PreviewTimer,
    /// The last pointer position on the row (row-local), `None` while it is elsewhere.
    pointer: Option<(f32, f32)>,
    /// The previewable card under that position at the last look.
    card_under: Option<String>,
    /// Image files drawn by this view, dropped from GPUI's image cache when it goes.
    images: BTreeSet<PathBuf>,
    /// File previews of this opening (in memory, at most [`THUMBNAIL_CAP`]), by file and time.
    thumbnails: HashMap<ThumbnailKey, Thumbnail>,
    /// The preview key of each file entry seen (`None`: its first file is gone).
    keys: HashMap<String, Option<ThumbnailKey>>,
    /// File entries whose key is being read.
    reading_keys: BTreeSet<String>,
    /// Whether the files the Open buttons point at are there.
    files: FileChecks,
    /// Formatting spans of this opening, by HTML file name (`None` while it is read).
    formatting: HashMap<String, Option<Arc<Vec<Span>>>>,
    /// Likely passwords whose text this opening shows (in memory only).
    revealed: BTreeSet<String>,
    clear: Entity<super::ClearButton>,
    _preview_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl ClipboardCards {
    fn new(
        model: Entity<ClipboardModel>,
        dispatch: Dispatch,
        close: CloseSection,
        debug: Option<DebugLog>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let placeholder = t!("clipboard.section.search");
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder.clone()));
        let subscriptions = vec![
            cx.observe(&model, |this, _, cx| {
                this.refresh(cx);
                cx.notify();
            }),
            cx.subscribe(&search, |this, search, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.query = search.read(cx).value().to_string();
                    this.refresh(cx);
                    this.selection.reset();
                    this.glide = None;
                    this.scroll.set_offset(point(px(0.0), px(0.0)));
                    cx.notify();
                }
            }),
            cx.on_release(|this: &mut Self, cx| {
                for path in std::mem::take(&mut this.images) {
                    ImageSource::from(path).remove_asset(cx);
                }
                for (_, thumbnail) in std::mem::take(&mut this.thumbnails) {
                    if let Thumbnail::Ready(image, _) = thumbnail {
                        ImageSource::from(image).remove_asset(cx);
                    }
                }
            }),
        ];
        let clear = cx.new(|cx| super::ClearButton::new(model.clone(), dispatch.clone(), cx));
        let shown = shown_cards(&model.read(cx).entries, "");
        Self {
            model,
            dispatch,
            close,
            debug,
            search,
            placeholder,
            query: String::new(),
            shown,
            selection: Selection::default(),
            scroll: ScrollHandle::new(),
            glide: None,
            preview: PreviewTimer::default(),
            pointer: None,
            card_under: None,
            images: BTreeSet::new(),
            thumbnails: HashMap::new(),
            formatting: HashMap::new(),
            keys: HashMap::new(),
            reading_keys: BTreeSet::new(),
            files: FileChecks::default(),
            revealed: BTreeSet::new(),
            clear,
            _preview_task: None,
            _subscriptions: subscriptions,
        }
    }

    /// Makes the cards' indexes again from the model's entries and the query.
    fn refresh(&mut self, cx: &App) {
        self.shown = shown_cards(&self.model.read(cx).entries, &self.query);
    }

    /// The entries of the cards, left to right.
    fn visible<'a>(&self, cx: &'a App) -> Vec<&'a Entry> {
        let entries = &self.model.read(cx).entries;
        self.shown
            .iter()
            .filter_map(|&index| entries.get(index))
            .collect()
    }

    fn card<'a>(&self, ix: usize, cx: &'a App) -> Option<&'a Entry> {
        let index = *self.shown.get(ix)?;
        self.model.read(cx).entries.get(index)
    }

    /// The large preview's size while it shows.
    fn preview_box(&self, cx: &App) -> Option<(f32, f32)> {
        let id = self.preview.shown()?;
        let entry = self
            .model
            .read(cx)
            .entries
            .iter()
            .find(|entry| entry.id == id)?;
        match card_content(entry, false) {
            CardContent::Image { size } => Some(preview_size(size)),
            CardContent::Files { .. } => match self.thumbnail_of(entry) {
                Some(Thumbnail::Ready(_, size)) => Some(preview_size(Some(*size))),
                _ => None,
            },
            _ => None,
        }
    }

    /// The cached preview of a file entry, if one was asked for.
    fn thumbnail_of(&self, entry: &Entry) -> Option<&Thumbnail> {
        let key = self.keys.get(&entry.id)?.as_ref()?;
        self.thumbnails.get(key)
    }

    /// Asks the OS (off the main thread) for the previews of the `built` cards' files not
    /// yet asked, and forgets those of entries no longer visible.
    fn request_thumbnails(&mut self, built: Range<usize>, cx: &mut Context<Self>) {
        let entries = &self.model.read(cx).entries;
        let ids: BTreeSet<&str> = self
            .shown
            .iter()
            .filter_map(|&index| entries.get(index))
            .map(|entry| entry.id.as_str())
            .collect();
        self.keys.retain(|id, _| ids.contains(id.as_str()));
        let mut reads = Vec::new();
        let mut previews = Vec::new();
        for entry in self.shown[built]
            .iter()
            .filter_map(|&index| entries.get(index))
        {
            let Some((path, _)) = thumbnail_file(entry) else {
                continue;
            };
            let key = match self.keys.get(&entry.id) {
                Some(Some(key)) => key.clone(),
                Some(None) => continue,
                None => {
                    if self.reading_keys.insert(entry.id.clone()) {
                        self.files.ask(&path, Instant::now());
                        reads.push((entry.id.clone(), path));
                    }
                    continue;
                }
            };
            if self.thumbnails.contains_key(&key) || self.thumbnails.len() >= THUMBNAIL_CAP {
                continue;
            }
            self.thumbnails.insert(key.clone(), Thumbnail::Loading);
            previews.push(key);
        }
        let wanted: BTreeSet<&ThumbnailKey> = self.keys.values().flatten().collect();
        self.thumbnails.retain(|key, _| wanted.contains(key));
        for (id, path) in reads {
            let looked = path.clone();
            let found = super::file_look::look(path.clone());
            cx.spawn(async move |this, cx| {
                let key = file_key(path, found.await.ok().flatten());
                let _ = this.update(cx, |this, cx| {
                    this.reading_keys.remove(&id);
                    this.files.found(looked, key.is_some(), Instant::now());
                    this.keys.insert(id, key);
                    cx.notify();
                });
            })
            .detach();
        }
        for key in previews {
            cx.spawn(async move |this, cx| {
                let path = key.path.clone();
                let png = cx
                    .background_executor()
                    .spawn(async move {
                        toolcrab_platform::file_thumbnail(
                            &path,
                            f64::from(THUMBNAIL_WIDTH),
                            f64::from(THUMBNAIL_HEIGHT),
                            2.0,
                        )
                    })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    let thumbnail = match png.ok().and_then(|png| Some((png_size(&png)?, png))) {
                        Some((size, png)) => Thumbnail::Ready(
                            Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Png, png)),
                            size,
                        ),
                        None => Thumbnail::Failed,
                    };
                    this.thumbnails.insert(key, thumbnail);
                    cx.notify();
                });
            })
            .detach();
        }
    }

    /// Reads the stored HTML of the `built` formatted cards and computes their spans, off the
    /// main thread, once per file and opening; spans of entries no longer visible go.
    fn request_formatting(&mut self, built: Range<usize>, cx: &mut Context<Self>) {
        let model = self.model.read(cx);
        let mut wanted = BTreeSet::new();
        let mut reads = Vec::new();
        for (index, &entry_index) in self.shown.iter().enumerate() {
            let Some(entry) = model.entries.get(entry_index) else {
                continue;
            };
            if self.masked(entry) {
                continue;
            }
            let (Some(text), Some(name)) = (
                plain_text(entry),
                entry.rich.as_ref().and_then(|rich| rich.html.clone()),
            ) else {
                continue;
            };
            wanted.insert(name.clone());
            if !built.contains(&index) || self.formatting.contains_key(&name) {
                continue;
            }
            let Some(path) = model.handle.rich_html_path(entry) else {
                continue;
            };
            self.formatting.insert(name.clone(), None);
            reads.push((name, path, text.to_string()));
        }
        self.formatting.retain(|name, _| wanted.contains(name));
        for (name, path, text) in reads {
            cx.spawn(async move |this, cx| {
                let spans = cx
                    .background_executor()
                    .spawn(async move {
                        std::fs::read(&path)
                            .map(|html| spans_from_html(&text, &html))
                            .unwrap_or_default()
                    })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if let Some(slot) = this.formatting.get_mut(&name) {
                        *slot = Some(Arc::new(spans));
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }

    /// True while this opening hides `entry`'s text.
    fn masked(&self, entry: &Entry) -> bool {
        entry.is_likely_secret() && !self.revealed.contains(&entry.id)
    }

    /// The spans of `entry` once read (`None`: plain, not read yet, or nothing aligned).
    fn spans(&self, entry: &Entry) -> Option<Arc<Vec<Span>>> {
        let name = entry.rich.as_ref()?.html.as_ref()?;
        self.formatting
            .get(name)?
            .clone()
            .filter(|spans| !spans.is_empty())
    }

    pub fn height(&self, cx: &App) -> f32 {
        let has_cards = !self.shown.is_empty();
        let banner = banner_height(self.model.read(cx).banner(), tokens::GAP);
        island_height(self.preview_box(cx), has_cards) + banner
    }

    fn hover_card(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        let now = Instant::now();
        let before = self.preview.shown().map(str::to_string);
        self.preview.hover(id.as_deref(), now);
        self.schedule_preview(now, cx);
        if self.preview.shown().map(str::to_string) != before {
            cx.notify();
        }
    }

    /// Wakes the preview timer when it is due.
    fn schedule_preview(&mut self, now: Instant, cx: &mut Context<Self>) {
        if let Some(deadline) = self.preview.deadline() {
            let wait = deadline.saturating_duration_since(now);
            self._preview_task = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                let _ = this.update(cx, |this, cx| {
                    if this.preview.tick(Instant::now()) {
                        cx.notify();
                    }
                });
            }));
        }
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let visible = self.visible(cx);
        if let Some(index) = self.selection.move_by(delta, &ids(&visible)) {
            self.glide = None;
            let offset = self.scroll.offset();
            let viewport = self.scroll.bounds().size.width.as_f32();
            let shown = scroll_to_show(index, -offset.x.as_f32(), viewport);
            self.scroll.set_offset(point(px(-shown), offset.y));
        }
        cx.notify();
    }

    fn selected<'a>(&mut self, cx: &'a App) -> Option<&'a Entry> {
        let index = self.selection.sync(&ids(&self.visible(cx)))?;
        self.card(index, cx)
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
            choose(&self.model, &self.dispatch, true, choice, cx);
        }
    }

    fn copy_nth(&mut self, action: &CopyNth, _: &mut Window, cx: &mut Context<Self>) {
        let id = selection::nth(&ids(&self.visible(cx)), action.n).map(str::to_string);
        if let Some(id) = id {
            let choice = Choice::new(&id, action.plain);
            choose(&self.model, &self.dispatch, true, choice, cx);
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

    fn dismiss(&mut self, _: &Dismiss, window: &mut Window, cx: &mut Context<Self>) {
        if self.query.is_empty() {
            (self.close)(window, cx);
            return;
        }
        self.search
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.query.clear();
        self.refresh(cx);
        self.selection.reset();
        cx.notify();
    }

    /// The card under the pointer, from its position against the row (not from element hover,
    /// which the preview could take away), drives the preview.
    fn on_row_pointer(
        &mut self,
        event: &gpui::MouseMoveEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let bounds = self.scroll.bounds();
        let x = (event.position.x - bounds.origin.x).as_f32();
        let y = (event.position.y - bounds.origin.y).as_f32();
        let offset = -self.scroll.offset().x.as_f32();
        let count = self.shown.len();
        let before = card_under(self.pointer, offset, count);
        self.pointer = Some((x, y));
        // Privacy mode shows the card under the pointer, whatever its kind.
        if card_under(self.pointer, offset, count) != before {
            cx.notify();
        }
        let card = self.card_under_pointer(cx);
        self.card_under = card.clone();
        self.hover_card(card, cx);
    }

    /// A wheel in whole lines steps by whole cards and is kept from the row's own scrolling (a few
    /// pixels per line); one in pixels is left to GPUI, which turns a vertical wheel sideways.
    fn on_wheel(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(debug) = &self.debug {
            debug(&scroll_line(&event.delta));
        }
        match event.delta {
            ScrollDelta::Lines(lines) => {
                cx.stop_propagation();
                self.step_by(notch_step(lines.x, lines.y), cx);
            }
            ScrollDelta::Pixels(_) => {
                self.glide = None;
                cx.notify();
            }
        }
    }

    /// The row's scroll distance now (0 = at the start).
    fn position(&self) -> f32 {
        -self.scroll.offset().x.as_f32()
    }

    /// Where the row is going: the running glide's end, else where it is.
    fn destination(&self) -> f32 {
        self.glide.map_or_else(|| self.position(), |glide| glide.to)
    }

    fn set_position(&self, position: f32) {
        let y = self.scroll.offset().y;
        self.scroll.set_offset(point(px(-position), y));
    }

    fn viewport(&self) -> f32 {
        self.scroll.bounds().size.width.as_f32()
    }

    /// Moves the row `steps` cards on from where it is going (so a burst adds up), gliding
    /// unless the system asks to reduce motion.
    fn step_by(&mut self, steps: isize, cx: &mut Context<Self>) {
        if steps == 0 {
            return;
        }
        let count = self.shown.len();
        let to = step_target(self.destination(), steps, count, self.viewport());
        if toolcrab_platform::reduce_motion() {
            self.glide = None;
            self.set_position(to);
        } else {
            self.glide = Some(Glide {
                from: self.position(),
                to,
                start: Instant::now(),
            });
        }
        cx.notify();
    }

    /// Moves the row by the whole cards it shows, back or on.
    fn page(&mut self, forward: bool, cx: &mut Context<Self>) {
        let page = page_size(self.viewport()) as isize;
        self.step_by(if forward { page } else { -page }, cx);
    }

    /// The previewable card (image or files) under the last pointer position, now.
    fn card_under_pointer(&self, cx: &App) -> Option<String> {
        let offset = -self.scroll.offset().x.as_f32();
        card_under(self.pointer, offset, self.shown.len())
            .and_then(|index| self.card(index, cx))
            .filter(|entry| {
                matches!(
                    entry.kind,
                    EntryKind::Image { .. } | EntryKind::Files { .. }
                )
            })
            .map(|entry| entry.id.clone())
    }

    /// After a scroll or a change of the cards, the card under a still pointer may be another:
    /// the preview follows with its full delay (see [`PreviewTimer::moved_under`]).
    fn follow_still_pointer(&mut self, cx: &mut Context<Self>) {
        if self.pointer.is_none() {
            return;
        }
        let card = self.card_under_pointer(cx);
        if card == self.card_under {
            return;
        }
        self.card_under = card.clone();
        let now = Instant::now();
        self.preview.moved_under(card.as_deref(), now);
        self.schedule_preview(now, cx);
    }
}

fn ids<'a>(entries: &[&'a Entry]) -> Vec<&'a str> {
    entries.iter().map(|entry| entry.id.as_str()).collect()
}

impl Render for ClipboardCards {
    /// Decision record: `docs/adr/0054-clipboard-rows-and-cards.md`.
    /// Decision record: `docs/adr/0057-gpui-and-toolkit-workarounds.md`.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        set_placeholder(&self.search, &mut self.placeholder, window, cx);
        if has_stale_index(&self.shown, self.model.read(cx).entries.len()) {
            self.refresh(cx);
        }
        let count = self.shown.len();
        if let Some(glide) = self.glide {
            let now = Instant::now();
            let max = max_scroll(count, self.viewport());
            self.set_position(glide.at(now).clamp(0.0, max));
            if glide.done(now) {
                self.glide = None;
            } else {
                window.request_animation_frame();
            }
        }
        let viewport = Some(self.viewport())
            .filter(|width| *width > 0.0)
            .unwrap_or(ISLAND_WIDTH);
        let built = built_cards(self.position(), viewport, count);
        self.request_thumbnails(built.clone(), cx);
        self.request_formatting(built.clone(), cx);
        self.follow_still_pointer(cx);
        let visible = self.visible(cx);
        let selected = self.selection.sync(&ids(&visible));
        let hovered = card_under(
            self.pointer,
            -self.scroll.offset().x.as_f32(),
            visible.len(),
        );
        let now = unix_now();
        let model = self.model.read(cx);
        let history_is_empty = model.entries.is_empty();
        let image_paths: Vec<Option<PathBuf>> = visible
            .iter()
            .map(|entry| model.handle.image_path(entry))
            .collect();
        self.images.extend(image_paths.iter().flatten().cloned());
        let paste = model.pastes();
        let looks: Vec<PathBuf> = visible
            .iter()
            .zip(&image_paths)
            .filter_map(|(entry, image)| open_target(entry, image.clone()))
            .flat_map(|target| self.files.to_look_at(&target, Instant::now()))
            .collect();

        let (can_back, can_on) = can_page(self.destination(), visible.len(), self.viewport());
        let search = h_flex()
            .h(px(tokens::SEARCH_HEIGHT))
            .gap(px(tokens::GAP))
            .items_center()
            .child(self.clear.clone())
            .child(div().flex_1().child(Input::new(&self.search).small()))
            .child(privacy_button(&self.model, "clipboard-cards-privacy", cx))
            .child(
                icon_button(
                    "clipboard-cards-previous",
                    IconName::ChevronLeft,
                    t!("clipboard.section.previous"),
                )
                .disabled(!can_back)
                .debug_selector(|| "clipboard-cards-previous".into())
                .on_each_click(cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.page(false, cx);
                })),
            )
            .child(
                icon_button(
                    "clipboard-cards-next",
                    IconName::ChevronRight,
                    t!("clipboard.section.next"),
                )
                .disabled(!can_on)
                .debug_selector(|| "clipboard-cards-next".into())
                .on_each_click(cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.page(true, cx);
                })),
            );
        let preview = self.preview.shown().and_then(|id| {
            let index = visible.iter().position(|entry| entry.id == id)?;
            let source: ImageSource = match self.thumbnail_of(visible[index]) {
                Some(Thumbnail::Ready(image, _)) => image.clone().into(),
                _ => image_paths[index].clone()?.into(),
            };
            let (width, height) = self.preview_box(cx)?;
            Some(
                div()
                    .h(px(height))
                    .flex_none()
                    .flex()
                    .justify_center()
                    .child(
                        img(source)
                            .w(px(width))
                            .h(px(height))
                            .rounded(px(tokens::RADIUS_CONTROL))
                            .bg(cx.theme().muted)
                            .object_fit(ObjectFit::Contain)
                            .with_fallback(|| {
                                div()
                                    .child(t!("clipboard.entry.image_missing"))
                                    .into_any_element()
                            }),
                    ),
            )
        });

        let empty_text = if history_is_empty {
            Some(t!("clipboard.section.empty"))
        } else if visible.is_empty() {
            Some(t!("clipboard.section.no_matches"))
        } else {
            None
        };
        let row = match empty_text {
            Some(text) => div()
                .h(px(tokens::EMPTY_STATE_HEIGHT))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(tokens::TEXT_BODY))
                .text_color(cx.theme().muted_foreground)
                .child(text)
                .into_any_element(),
            None => {
                let step = tokens::CARD_WIDTH + tokens::CARD_GAP;
                let spacer = |cards: usize| {
                    (cards > 0).then(|| {
                        div()
                            .flex_none()
                            .w(px(cards as f32 * step - tokens::CARD_GAP))
                    })
                };
                let (before, after) = (spacer(built.start), spacer(visible.len() - built.end));
                let cards: Vec<_> = visible[built.clone()]
                    .iter()
                    .zip(image_paths[built.clone()].iter().cloned())
                    .zip(built.clone())
                    .map(|((entry, path), index)| {
                        self.render_card(
                            entry,
                            path,
                            index,
                            selected == Some(index),
                            hovered == Some(index),
                            paste,
                            now,
                            cx,
                        )
                    })
                    .collect();
                let offset = -self.scroll.offset().x.as_f32();
                let max = self.scroll.max_offset().x.as_f32();
                let (fade_left, fade_right) = edge_fades(offset, max + 1.0, 1.0);
                let background = cx.theme().background;
                let fade = |towards_right: bool| {
                    let angle = if towards_right { 90.0 } else { 270.0 };
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .w(px(tokens::EDGE_FADE))
                        .when(towards_right, |this| this.right_0())
                        .when(!towards_right, |this| this.left_0())
                        .bg(linear_gradient(
                            angle,
                            linear_color_stop(background.opacity(0.0), 0.0),
                            linear_color_stop(background, 1.0),
                        ))
                };
                div()
                    .id("clipboard-cards-area")
                    .relative()
                    .h(px(tokens::CARD_HEIGHT))
                    .flex_none()
                    .on_mouse_move(cx.listener(Self::on_row_pointer))
                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                        if !hovered {
                            this.pointer = None;
                            this.card_under = None;
                            this.hover_card(None, cx);
                            cx.notify();
                        }
                    }))
                    .child(
                        div()
                            .id("clipboard-cards")
                            .size_full()
                            .flex()
                            .flex_row()
                            .overflow_x_scroll()
                            .track_scroll(&self.scroll)
                            .child(
                                div()
                                    .id("clipboard-cards-strip")
                                    .flex_none()
                                    .min_w_full()
                                    .h_full()
                                    .flex()
                                    .flex_row()
                                    .gap(px(tokens::CARD_GAP))
                                    .on_scroll(cx.listener(Self::on_wheel))
                                    .children(before)
                                    .children(cards)
                                    .children(after),
                            ),
                    )
                    .when(fade_left, |this| this.child(fade(false)))
                    .when(fade_right, |this| this.child(fade(true)))
                    .into_any_element()
            }
        };

        super::look_at_files(looks, |this: &mut Self| &mut this.files, cx);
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
            .child(search)
            .children(banner_bar(&self.model, cx))
            .child(row)
            .children(preview)
    }
}

/// A picture fitted into the card's preview area: drawn at `size` (its fitted size) when
/// known, else contained in the area; centred, on a neutral background, clipped.
fn picture(source: ImageSource, size: Option<(f32, f32)>, background: gpui::Hsla) -> gpui::Div {
    let image = img(source)
        .object_fit(ObjectFit::Contain)
        .with_fallback(|| {
            div()
                .child(t!("clipboard.entry.image_missing"))
                .into_any_element()
        });
    let image = match size {
        Some((width, height)) => image.w(px(width)).h(px(height)),
        None => image.size_full(),
    };
    div()
        .relative()
        .size_full()
        .p(px(PREVIEW_INSET))
        .overflow_hidden()
        .flex()
        .items_center()
        .justify_center()
        .bg(background)
        .child(image)
}

/// A flat tile in place of a picture, laid out like [`picture`]: `size` when known, else the
/// whole area.
fn tile(size: Option<(f32, f32)>, background: gpui::Hsla, color: gpui::Hsla) -> gpui::Div {
    let block = div().rounded(px(4.0)).bg(color);
    let block = match size {
        Some((width, height)) => block.w(px(width)).h(px(height)),
        None => block.size_full(),
    };
    div()
        .size_full()
        .p(px(PREVIEW_INSET))
        .overflow_hidden()
        .flex()
        .items_center()
        .justify_center()
        .bg(background)
        .child(block)
}

/// A file preview of this opening.
enum Thumbnail {
    Loading,
    /// The PNG and its pixel size.
    Ready(Arc<gpui::Image>, (u32, u32)),
    Failed,
}

impl ClipboardCards {
    fn file_state(&self, entry: &Entry) -> FilePreview {
        let exists = self.keys.get(&entry.id).is_none_or(|key| key.is_some());
        let cached = self.thumbnail_of(entry).map(|thumbnail| match thumbnail {
            Thumbnail::Loading => None,
            Thumbnail::Ready(..) => Some(true),
            Thumbnail::Failed => Some(false),
        });
        file_preview(exists, cached)
    }

    fn file_ready(&self, entry: &Entry) -> Option<Arc<gpui::Image>> {
        match self.thumbnail_of(entry) {
            Some(Thumbnail::Ready(image, _)) if self.file_state(entry) == FilePreview::Ready => {
                Some(image.clone())
            }
            _ => None,
        }
    }

    fn file_missing(&self, entry: &Entry) -> bool {
        self.file_state(entry) == FilePreview::Missing
    }

    /// A file card's preview: the picture from the OS with a "+N" badge, or the missing
    /// placeholder.
    fn render_file_preview(
        &self,
        entry: &Entry,
        muted: gpui::Hsla,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let theme = cx.theme();
        let extra = thumbnail_file(entry).map_or(0, |(_, extra)| extra);
        let size = match self.thumbnail_of(entry) {
            Some(Thumbnail::Ready(_, size)) => card_picture_size(Some(*size)),
            _ => None,
        };
        match self.file_ready(entry) {
            Some(image) => picture(image.into(), size, theme.muted)
                .when_some(badge(extra), |this, badge| {
                    this.child(
                        div()
                            .absolute()
                            .top_1()
                            .right_1()
                            .px_1()
                            .rounded(px(4.0))
                            .bg(theme.background.opacity(0.85))
                            .text_size(px(tokens::TEXT_SMALL))
                            .child(badge),
                    )
                })
                .into_any_element(),
            None => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_color(muted)
                .child(t!("clipboard.entry.file_missing"))
                .into_any_element(),
        }
    }

    /// Privacy mode's stand-in for a card's preview: a flat tile where a picture would be, at
    /// its size, else muted bars for the lines.
    fn render_hidden(
        &self,
        entry: &Entry,
        content: &CardContent,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let theme = cx.theme();
        let tile = |size| tile(size, theme.muted, theme.muted_foreground.opacity(0.2));
        match content {
            CardContent::Image { size } => tile(card_picture_size(*size)).into_any_element(),
            CardContent::Files { .. } if self.file_ready(entry).is_some() => {
                let size = match self.thumbnail_of(entry) {
                    Some(Thumbnail::Ready(_, size)) => card_picture_size(Some(*size)),
                    _ => None,
                };
                tile(size).into_any_element()
            }
            _ => {
                let color = theme.muted_foreground.opacity(0.35);
                let line = px(tokens::CARD_TEXT * 1.25);
                div()
                    .size_full()
                    .p_2()
                    .overflow_hidden()
                    .children(
                        placeholder_bars(&entry.kind, tokens::CARD_TEXT_LINES)
                            .into_iter()
                            .map(|width| {
                                div()
                                    .h(line)
                                    .flex()
                                    .items_center()
                                    .child(placeholder_bar(width, color))
                            }),
                    )
                    .into_any_element()
            }
        }
    }

    /// Decision record: `docs/adr/0054-clipboard-rows-and-cards.md`.
    /// Decision record: `docs/adr/0057-gpui-and-toolkit-workarounds.md`.
    #[expect(
        clippy::too_many_arguments,
        reason = "the list looks up the picture, the card's state and the time once per draw and passes plain values, so a card does not read them again"
    )]
    fn render_card(
        &self,
        entry: &Entry,
        image_path: Option<PathBuf>,
        index: usize,
        selected: bool,
        hovered: bool,
        paste: bool,
        now: u64,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let likely = entry.is_likely_secret();
        let privacy = self.model.read(cx).privacy();
        let look = content_look(privacy, hovered, likely, !self.masked(entry));
        let masked = look == ContentLook::Masked;
        let content = card_content(entry, !masked);
        let warning = theme.warning;
        let color = |border| match border {
            CardBorder::Selected => theme.ring,
            CardBorder::Hovered => theme.muted_foreground,
            CardBorder::Secret => warning,
            CardBorder::Plain => theme.border,
        };
        let border = color(card_border(selected, likely, false));
        let hover_border = color(card_border(selected, likely, true));
        let muted = theme.muted_foreground;
        let mono = theme.mono_font_family.clone();
        let fade_color = theme.secondary;
        let card_background = theme.secondary;
        let meta = match &content {
            CardContent::Image { size: Some(size) } => pixel_size(*size),
            _ => relative_time(entry.created_at, now),
        };
        let open = open_target(entry, image_path.clone());

        let preview = match content {
            _ if look == ContentLook::Hidden => self.render_hidden(entry, &content, cx),
            CardContent::Files { .. }
                if self.file_ready(entry).is_some() || self.file_missing(entry) =>
            {
                self.render_file_preview(entry, muted, cx)
            }
            CardContent::Text { lines, more } | CardContent::Files { names: lines, more } => {
                let files = matches!(entry.kind, EntryKind::Files { .. });
                let max_lines = if matches!(entry.kind, EntryKind::Link { .. }) {
                    1
                } else {
                    tokens::CARD_TEXT_LINES
                };
                let styled = (!masked)
                    .then(|| self.spans(entry))
                    .flatten()
                    .zip(plain_text(entry))
                    .map(|(spans, text)| card_lines_styled(text, max_lines, &spans).0);
                let link_color = theme.link;
                let lines: Vec<gpui::AnyElement> = match styled {
                    Some(styled) => styled
                        .into_iter()
                        .map(|(line, spans)| {
                            let highlights: Vec<_> = spans
                                .iter()
                                .map(|span| (span.range.clone(), highlight(span.style, link_color)))
                                .collect();
                            div()
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .child(gpui::StyledText::new(line).with_highlights(highlights))
                                .into_any_element()
                        })
                        .collect(),
                    None => lines
                        .into_iter()
                        .map(|line| {
                            let line = if files { format!("📄 {line}") } else { line };
                            div()
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .child(line)
                                .into_any_element()
                        })
                        .collect(),
                };
                div()
                    .relative()
                    .size_full()
                    .p_2()
                    .overflow_hidden()
                    .when(!files, |this| this.font_family(mono))
                    .text_size(px(tokens::CARD_TEXT))
                    .children(lines)
                    .when(more, |this| {
                        this.child(
                            div()
                                .absolute()
                                .left_0()
                                .right_0()
                                .bottom_0()
                                .h(px(24.0))
                                .bg(linear_gradient(
                                    180.0,
                                    linear_color_stop(fade_color.opacity(0.0), 0.0),
                                    linear_color_stop(fade_color, 1.0),
                                )),
                        )
                    })
                    .into_any_element()
            }
            CardContent::Image { size } => {
                let placeholder = move || {
                    div()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(muted)
                        .child(t!("clipboard.entry.image_missing"))
                        .into_any_element()
                };
                let size = card_picture_size(size);
                match image_path {
                    Some(path) => picture(path.into(), size, theme.muted).into_any_element(),
                    None => placeholder(),
                }
            }
        };

        let id = entry.id.clone();
        let pinned = entry.pinned;
        let (choose_model, choose_dispatch) = (self.model.clone(), self.dispatch.clone());
        let pin = self.dispatch.clone();
        let delete = self.dispatch.clone();
        let (pin_command, pin_icon) = if pinned {
            (crate::UNPIN, IconName::StarFill)
        } else {
            (crate::PIN, IconName::Star)
        };
        let (pin_id, delete_id, open_id) = (id.clone(), id.clone(), id.clone());
        let actions = self.model.read(cx).actions(entry);
        let never_button = rule_button(
            &self.model,
            entry,
            AppRule::Never,
            actions.never_save,
            SharedString::from(format!("card-never-{id}")),
            cx,
        );
        let app = entry_look(&self.model, entry, cx);
        let app_chip = app_badge(
            app,
            12.0,
            !likely,
            SharedString::from(format!("card-app-{id}")),
            muted,
        );
        let app_chip = (likely || app_chip.is_some()).then(|| {
            h_flex()
                .absolute()
                .left_1()
                .bottom_1()
                .max_w(px(tokens::CARD_WIDTH - 12.0))
                .gap_1()
                .px_1()
                .rounded(px(4.0))
                .bg(theme.background.opacity(0.85))
                .when(likely, |this| this.child(likely_label(warning)))
                .children(app_chip)
        });
        let hint =
            (index < 9).then(|| toolcrab_ui::i18n::primary_shortcut(&(index + 1).to_string()));
        let click: SharedString = self
            .model
            .read(cx)
            .deletes_in(entry, now)
            .unwrap_or_else(|| click_hint(paste))
            .into();
        let likely_bar = likely.then(|| {
            let reveal_id = id.clone();
            let mut buttons = vec![reveal_button(
                SharedString::from(format!("card-reveal-{id}")),
                !masked,
                cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    if !this.revealed.remove(&reveal_id) {
                        this.revealed.insert(reveal_id.clone());
                    }
                    cx.notify();
                }),
            )];
            buttons.extend(likely_buttons(
                &self.model,
                &self.dispatch,
                entry,
                actions,
                "card-",
                cx,
            ));
            buttons
        });
        let open_close = self.close.clone();
        let open_button = open.map(|target| {
            let missing = self.files.missing(&target);
            icon_button(
                SharedString::from(format!("card-open-{open_id}")),
                Lucide::ExternalLink,
                open_tooltip(missing),
            )
            .disabled(missing)
            .debug_selector(move || format!("card-open-{open_id}"))
            .on_first_click(move |_, window, cx| {
                cx.stop_propagation();
                super::open_entry(&target);
                open_close(window, cx);
            })
        });

        let plain_button = shows_plain_button(entry.has_rich()).then(|| {
            let (model, dispatch) = (self.model.clone(), self.dispatch.clone());
            let plain_id = id.clone();
            icon_button(
                SharedString::from(format!("card-plain-{plain_id}")),
                Lucide::RemoveFormatting,
                plain_tooltip(paste),
            )
            .debug_selector({
                let selector = format!("card-plain-{plain_id}");
                move || selector
            })
            .on_first_click(row_click(move |cx| {
                let choice = Choice::new(&plain_id, true);
                choose(&model, &dispatch, true, choice, cx);
            }))
        });

        let bar = h_flex()
            .h(px(tokens::CARD_BAR_HEIGHT))
            .flex_none()
            .bg(card_background)
            .px_2()
            .gap_1()
            .items_center()
            .border_t_1()
            .border_color(theme.border)
            .text_size(px(tokens::TEXT_SMALL))
            .text_color(muted)
            .child(div().flex_1().min_w_0().truncate().child(meta));
        let bar = match likely_bar {
            Some(buttons) => bar.children(buttons),
            None => bar
                .children(plain_button)
                .children(open_button)
                .children(never_button)
                .child(
                    icon_button(
                        SharedString::from(format!("card-pin-{pin_id}")),
                        pin_icon,
                        pin_tooltip(pinned),
                    )
                    .debug_selector({
                        let selector = format!("card-pin-{pin_id}");
                        move || selector
                    })
                    .on_first_click(row_click(move |cx| {
                        pin(command(pin_command, &pin_id), cx);
                    })),
                )
                .child(
                    icon_button(
                        SharedString::from(format!("card-delete-{delete_id}")),
                        IconName::Close,
                        delete_tooltip(&self.model, cx),
                    )
                    .debug_selector({
                        let selector = format!("card-delete-{delete_id}");
                        move || selector
                    })
                    .on_first_click(delete_click(delete, delete_id)),
                ),
        };

        let info = format!("card-info-{id}");
        v_flex()
            .id(SharedString::from(format!("card-{id}")))
            .w(px(tokens::CARD_WIDTH))
            .h(px(tokens::CARD_HEIGHT))
            .flex_none()
            .rounded(px(tokens::RADIUS_CONTROL + 2.0))
            .border_1()
            .border_color(border)
            .bg(theme.secondary)
            .overflow_hidden()
            .cursor_pointer()
            .hover(move |style| style.border_color(hover_border))
            .on_first_click(move |event, _, cx| {
                let choice = Choice::new(&id, event.modifiers().shift);
                choose(&choose_model, &choose_dispatch, true, choice, cx);
            })
            .child(
                div()
                    .relative()
                    .h(px(card_picture_box().1 + 2.0 * PREVIEW_INSET))
                    .flex_none()
                    .overflow_hidden()
                    .child(preview)
                    .children(app_chip),
            )
            .child(
                h_flex()
                    .h(px(tokens::CARD_HINT_HEIGHT))
                    .flex_none()
                    .bg(card_background)
                    .px_2()
                    .gap_1()
                    .justify_between()
                    .items_center()
                    .text_size(px(tokens::TEXT_SMALL - 1.0))
                    .text_color(muted.opacity(0.8))
                    .debug_selector(move || info)
                    .child(div().flex_1().min_w_0().truncate().child(click))
                    .children(hint.map(|hint| div().flex_none().whitespace_nowrap().child(hint))),
            )
            .child(bar)
    }
}

/// What a card's outline shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CardBorder {
    /// The keyboard selection.
    Selected,
    /// Under the pointer: neutral, so it is never taken for the selection.
    Hovered,
    /// A likely secret.
    Secret,
    Plain,
}

fn card_border(selected: bool, likely_secret: bool, hovered: bool) -> CardBorder {
    match (selected, hovered, likely_secret) {
        (true, _, _) => CardBorder::Selected,
        (false, true, _) => CardBorder::Hovered,
        (false, false, true) => CardBorder::Secret,
        (false, false, false) => CardBorder::Plain,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};
    use toolcrab_ui::Presentation;

    use super::super::tests::{click_at, middle, opened, text_entry};

    #[gpui::test]
    fn a_double_click_on_the_eye_of_a_card_shows_the_password(cx: &mut TestAppContext) {
        let likely = Some(crate::service::SecretMark::Likely);
        let entries = vec![text_entry("a", "a", likely), text_entry("b", "b", likely)];
        let (opened, cx) = opened(Presentation::Island, entries, cx);
        let cards = opened.view.clone().downcast::<ClipboardCards>().unwrap();
        let eye = middle("card-reveal-a", cx);
        for (click_count, shows) in [(2, false), (1, true), (2, true), (3, true), (1, false)] {
            click_at(eye, click_count, cx);
            let revealed = cards.read_with(cx, |cards, _| cards.revealed.contains("a"));
            assert_eq!(revealed, shows, "click {click_count}");
        }
        assert!(opened.sent.borrow().is_empty(), "the card is not chosen");
    }

    #[gpui::test]
    fn each_fast_click_on_an_arrow_turns_a_page_unless_it_began_elsewhere(cx: &mut TestAppContext) {
        let entries = (0..100).map(|n| text_entry(&n.to_string(), "x", None));
        let (opened, cx) = opened(Presentation::Island, entries.collect(), cx);
        let cards = opened.view.clone().downcast::<ClipboardCards>().unwrap();
        let page = cards.read_with(cx, |cards, _| page_size(cards.viewport()));
        assert!(100 > 5 * page, "room for the pages below");
        let width = page as f32 * (tokens::CARD_WIDTH + tokens::CARD_GAP);
        let pages = |cx: &mut VisualTestContext| {
            cards.read_with(cx, |cards, _| {
                (cards.destination() / width).round() as usize
            })
        };
        let [privacy, back, on] = [
            "clipboard-cards-privacy",
            "clipboard-cards-previous",
            "clipboard-cards-next",
        ]
        .map(|button| middle(button, cx));
        for (at, click_count, expected) in [
            (privacy, 1, 0),
            (on, 2, 0),
            (on, 1, 1),
            (on, 2, 2),
            (on, 3, 3),
            (back, 4, 3),
            (back, 1, 2),
            (back, 2, 1),
            (back, 3, 0),
            (on, 1, 1),
        ] {
            click_at(at, click_count, cx);
            assert_eq!(pages(cx), expected, "{at:?}, click {click_count}");
        }
        assert!(opened.sent.borrow().is_empty(), "no card is chosen");
    }

    #[test]
    fn the_card_under_the_pointer_is_outlined_unlike_the_selected_one() {
        for likely in [false, true] {
            assert_eq!(card_border(false, likely, true), CardBorder::Hovered);
            assert_eq!(card_border(true, likely, true), CardBorder::Selected);
            assert_eq!(card_border(true, likely, false), CardBorder::Selected);
        }
        assert_eq!(card_border(false, true, false), CardBorder::Secret);
        assert_eq!(card_border(false, false, false), CardBorder::Plain);
    }

    #[test]
    fn a_scroll_line_names_both_axes_and_the_unit() {
        assert_eq!(
            scroll_line(&ScrollDelta::Pixels(gpui::point(
                gpui::px(-12.5),
                gpui::px(0.0)
            ))),
            "scroll dx -12.5 dy 0.0 (pixels)"
        );
        assert_eq!(
            scroll_line(&ScrollDelta::Lines(gpui::point(0.0, 1.0))),
            "scroll dx 0.00 dy 1.00 (lines)"
        );
    }

    #[test]
    fn each_basic_style_has_its_look_and_nothing_else_is_taken() {
        let link_color = gpui::red();
        assert_eq!(
            highlight(Style::default(), link_color),
            gpui::HighlightStyle::default()
        );
        let all = Style {
            bold: true,
            italic: true,
            underline: false,
            strike: true,
            link: true,
            code: true,
        };
        let look = highlight(all, link_color);
        assert_eq!(look.font_weight, Some(gpui::FontWeight::BOLD));
        assert_eq!(look.font_style, Some(gpui::FontStyle::Italic));
        assert_eq!(
            look.color,
            Some(link_color),
            "links in the theme's link colour"
        );
        assert!(look.underline.is_some(), "links are underlined");
        assert!(look.strikethrough.is_some());
        assert_eq!(look.background_color, None, "never a background");
        let code = Style {
            code: true,
            ..Style::default()
        };
        assert_eq!(
            highlight(code, link_color),
            gpui::HighlightStyle::default(),
            "cards are monospace already"
        );
    }
}
