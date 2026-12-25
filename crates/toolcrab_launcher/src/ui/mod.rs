//! The "Launcher" section (gpui + gpui-component): a search field over a grid of tiles, the same
//! in the popover, the island and the main window; in the launcher window each tile has a row of
//! its own (`Layout`). A click on an app's tile opens it through
//! `Launcher`, one on a tile of Toolcrab's own actions runs it through the `UiRegistry`; the keys
//! are optional extras. The microphone button in the field fills it with one spoken phrase
//! (`Phrase`), which opens nothing by itself. Only the rows in view are built, and only their
//! icons are loaded.

mod card;
pub mod contract;
mod files;
mod folders;
mod kept;
pub mod logic;
mod picture;
mod refused;
mod searched;
pub mod strip;
pub mod times;
pub mod understand;

use std::cell::Cell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use futures::StreamExt;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, Context, Div, Entity, EntityId, EntityInputHandler, FocusHandle,
    Focusable, FontWeight, Image, ImageFormat, KeyBinding, KeyDownEvent, KeyUpEvent, Modifiers,
    MouseButton, NoAction, ObjectFit, Role, ScrollHandle, SharedString, Subscription, WeakEntity,
    Window, WindowTextSystem, actions, canvas, div, img, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Icon, Sizable, h_flex, v_flex};
use toolcrab_platform::{AppId, utc_offset};
use toolcrab_ui::feature::{Action, OnChange, UiRegistry};
use toolcrab_ui::phrase::{self, Mic, Phrase};
use toolcrab_ui::rows::Rows;
use toolcrab_ui::{
    CloseSection, Lucide, Presentation, Section, host, i18n, key, labelled_icon_button, t, tokens,
};

use crate::service::files::FileIndex;
use crate::service::files::preview::{Picture, Pictures};
use crate::service::files::search::{FileResults, FileSearch};
use crate::service::launcher::{Launcher, Snapshot};
use crate::service::usage::Usage;
use files::FileUse;
use logic::{
    Asked, FileAnswer, FileHeading, FileState, Filter, Group, Guard, Layout, Row, StateLine, Step,
    Tile, TileKind,
};
use times::{Period, Times};

const CONTEXT: &str = "LauncherSection";
const ICON_SIZE: f32 = 32.0;
/// The size of an icon beside its title (`Layout::List`).
const LINE_ICON_SIZE: f32 = 28.0;
/// The largest icon drawn, sharp at 2×.
const ICON_PIXELS: u32 = 64;
const NAME_SIZE: f32 = 12.0;
/// The size of a title beside its icon (`Layout::List`).
const LINE_NAME_SIZE: f32 = 17.0;
const MIC_SIZE: f32 = 28.0;
/// Beside a chip's name, inside the outline.
const CHIP_PADDING: f32 = 8.0;
const CHIP_OUTLINE: f32 = 1.0;
const NAME_LINE: f32 = 15.0;
/// Longer than the wait before a held key's first repeat (660 ms by default on X11), and short
/// enough that a release the section never saw does not block Enter for long.
const REPEAT_GAP: Duration = Duration::from_secs(1);
/// How long after a second look at the folders a section that stays open may ask for the next one.
const LOOK_GAP: Duration = Duration::from_secs(5 * 60);

actions!(
    launcher,
    [
        /// Select the tile to the left.
        SelectLeft,
        /// Select the tile to the right.
        SelectRight,
        /// Select the tile above.
        SelectUp,
        /// Select the tile below.
        SelectDown,
        /// End the drag of a file, else the listening, else list the files of all times again, else
        /// clear the search, or close when it is empty.
        Dismiss,
    ]
);

/// Registers the section's key bindings. Call once, after `gpui_component::init`.
pub fn init(cx: &mut App) {
    // For the field too: it binds these keys itself, and the deepest context wins.
    for context in [CONTEXT, "LauncherSection > Input"] {
        cx.bind_keys([
            KeyBinding::new("left", SelectLeft, Some(context)),
            KeyBinding::new("right", SelectRight, Some(context)),
            KeyBinding::new("up", SelectUp, Some(context)),
            KeyBinding::new("down", SelectDown, Some(context)),
            // An action cannot tell a held key; the section's `on_key_down` opens the tile.
            KeyBinding::new("enter", NoAction {}, Some(context)),
            KeyBinding::new("escape", Dismiss, Some(context)),
        ]);
    }
}

/// Actions of the features that the section leaves out; their own sections have a button for each.
const LEFT_OUT: [&str; 4] = [
    "media.play_pause",
    "media.next",
    "audio.mute_all",
    "audio.mic_mute",
];

/// The actions the section offers now, without those of `LEFT_OUT`; none without a registry.
pub fn offered(cx: &App) -> Vec<Action> {
    let Some(uis) = cx.try_global::<UiRegistry>() else {
        return Vec::new();
    };
    let mut actions = uis.actions(crate::ID, cx);
    actions.retain(|action| !LEFT_OUT.contains(&action.id.as_ref()));
    actions
}

/// What the user ran from the launcher.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ran {
    App,
    Action,
    File,
}

/// An app or a file that did not open or an action that failed. `number` tells two failures of one
/// apart.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Failure {
    ran: Ran,
    title: String,
    number: u64,
}

/// The launcher as a GPUI entity: it wakes its observers when the list, an icon, the last
/// failure, the state of a folder of the file search or its index changed, or an answer of that
/// search or the picture of a file came.
/// It is the one owner of `Files::on_change`, `FileSearch::on_change` and `Pictures::on_change`.
pub struct LauncherModel {
    launcher: Arc<Launcher>,
    files: Arc<crate::service::files::service::Files>,
    file_search: Arc<FileSearch>,
    /// `FileSearch::results` as the observers were last told of them. Every section sees an answer
    /// here before one that lacks its own can ask again, which would replace that answer.
    file_results: Arc<FileResults>,
    pictures: Pictures,
    /// As `Files::folders` gave them last.
    folders: Vec<crate::service::files::service::FolderStatus>,
    /// Those of `folders` that were read before (`folders::was_read`).
    read_before: std::collections::HashSet<std::path::PathBuf>,
    /// [`searched::settled`] of `folders`.
    settled: Vec<crate::service::files::service::FolderStatus>,
    /// [`logic::refused_folders`] of `folders`, for the notice.
    refused: Vec<std::path::PathBuf>,
    /// [`logic::refused_themselves`] of `folders`.
    refused_themselves: Vec<std::path::PathBuf>,
    /// Whether a reading the user waits for has not ended, as last seen.
    is_reading: bool,
    /// Grows when `is_reading` ended, and when the first reading of a folder did while others are
    /// still read: a section then asks for its files again.
    readings: u64,
    /// Whether what [`Self::look_again`] asked for has not ended, as last looked at.
    is_looking_again: bool,
    /// `Files::index` as last looked at, also after a reading that no state shows.
    index: Weak<FileIndex>,
    /// The user's own folders, which `card.rs` offers to search; none until `offer_folders`.
    offered: Vec<std::path::PathBuf>,
    /// Whether the last try to open the system's folder window failed.
    picker_failed: bool,
    /// By `Item::key`; `None` while an icon loads and for an app without one.
    icons: HashMap<String, Option<Arc<Image>>>,
    failed: Option<Failure>,
    failures: u64,
    /// The drag of a section that went when no window was left to end it in.
    left_drag: WeakEntity<files::DraggedName>,
    /// The search the next section that the user opens goes on with.
    kept_search: Option<kept::KeptSearch>,
}

impl LauncherModel {
    /// Creates the model and starts listening for changes. Create it once per app.
    pub fn with_files(
        launcher: Arc<Launcher>,
        files: Arc<crate::service::files::service::Files>,
        file_search: Arc<FileSearch>,
        cx: &mut App,
    ) -> Entity<Self> {
        let (sender, mut changes) = futures::channel::mpsc::unbounded::<()>();
        let (answered, pictured) = (sender.clone(), sender.clone());
        launcher.on_change(move || {
            let _ = sender.unbounded_send(());
        });
        file_search.on_change(move || {
            let _ = answered.unbounded_send(());
        });
        let pictures = Pictures::new(launcher.clone());
        pictures.on_change(move || {
            let _ = pictured.unbounded_send(());
        });
        let (on_folders, folder_changes) = toolcrab_ui::follow::changes();
        files.on_change(move || on_folders());
        let model = cx.new(|_| {
            let mut model = Self {
                launcher,
                files,
                file_search,
                file_results: Arc::default(),
                pictures,
                folders: Vec::new(),
                read_before: Default::default(),
                settled: Vec::new(),
                refused: Vec::new(),
                refused_themselves: Vec::new(),
                is_reading: false,
                readings: 0,
                is_looking_again: false,
                index: Weak::new(),
                offered: Vec::new(),
                picker_failed: false,
                icons: HashMap::new(),
                failed: None,
                failures: 0,
                left_drag: WeakEntity::new_invalid(),
                kept_search: None,
            };
            model.take_folders();
            model
        });
        folder_changes.follow(&model, Self::take_folders, cx);
        let weak = model.downgrade();
        cx.spawn(async move |cx| {
            while changes.next().await.is_some() {
                let told = weak.update(cx, |model, cx| {
                    model.file_results = model.file_search.results();
                    cx.notify();
                });
                if told.is_err() {
                    return;
                }
            }
        })
        .detach();
        model
    }

    /// Takes the folders' states and the index from the service; true when one changed or a reading
    /// or a look ended.
    fn take_folders(&mut self) -> bool {
        use crate::service::files::roots::FolderState::{Reading, Waiting};
        // Of one moment: with the end of a reading or a look its index is seen too.
        let seen = self.files.seen();
        let (now, index) = (seen.folders, seen.index);
        let has_looked = self.is_looking_again && !seen.is_looking_again;
        self.is_looking_again = seen.is_looking_again;
        let is_new_index = !Weak::ptr_eq(&index, &self.index);
        self.index = index;
        let is_reading = now
            .iter()
            .any(|status| matches!(status.state, Waiting | Reading));
        // A folder that went, came back and was read since the last look shows no reading.
        let is_anew = self.folders.iter().any(|old| {
            now.iter()
                .any(|status| status.chosen == old.chosen && status.added != old.added)
        });
        let read = now
            .iter()
            .filter(|status| folders::was_read(self.read_before.contains(&status.chosen), status));
        let read: std::collections::HashSet<_> = read.map(|status| status.chosen.clone()).collect();
        let ended = (self.is_reading || is_anew) && !is_reading;
        self.is_reading = is_reading;
        self.readings += u64::from(ended || !read.is_subset(&self.read_before));
        if now == self.folders {
            return ended || is_new_index || has_looked;
        }
        self.settled = searched::settled(&self.settled, &now, &read);
        self.read_before = read;
        self.refused = logic::refused_folders(&self.refused_themselves, &now);
        self.refused_themselves = logic::refused_themselves(&self.refused_themselves, &now);
        self.folders = now;
        true
    }

    /// Asks for a picture of the file at `path` that fits in `width` × `height` points at `scale`
    /// pixels per point; gives the `Picture::generation` of the answer ([`Pictures::ask`]).
    pub fn ask_picture(&self, path: &std::path::Path, width: f64, height: f64, scale: f64) -> u64 {
        self.pictures.ask(path, width, height, scale)
    }

    /// The last answer to `ask_picture`, also while a newer one is awaited; none after
    /// `forget_picture`.
    pub fn picture(&self) -> Option<Arc<Picture>> {
        self.pictures.latest()
    }

    /// Frees the last picture and drops the one awaited. To be called when no picture is shown any
    /// more, also when the module is turned off. Wakes no observer.
    pub fn forget_picture(&self) {
        self.pictures.forget();
    }

    /// One for each folder of the file search; none while it or the module is off.
    pub fn folders(&self) -> &[crate::service::files::service::FolderStatus] {
        &self.folders
    }

    /// Whether a reading the user waits for runs, from the moment it was asked for.
    pub fn is_reading(&self) -> bool {
        self.is_reading
    }

    /// Whether the first reading of the folder `chosen` waits or runs.
    pub fn is_first_reading(&self, chosen: &std::path::Path) -> bool {
        use crate::service::files::roots::FolderState::{Reading, Waiting};
        let mut folders = self.folders.iter();
        folders.any(|status| {
            status.chosen == chosen
                && matches!(status.state, Waiting | Reading)
                && !self.read_before.contains(chosen)
        })
    }

    /// The folder `chosen` as the Settings page tells of it: one refused itself stays so while
    /// it is read again.
    fn shown_folder(
        &self,
        chosen: &std::path::Path,
    ) -> Option<crate::service::files::service::FolderStatus> {
        use crate::service::files::roots::FolderState::{PrivacyRefused, Reading, Waiting};
        let mut folders = self.folders.iter();
        let mut status = folders.find(|status| status.chosen == chosen)?.clone();
        let is_refused = (self.refused_themselves.iter()).any(|refused| refused == chosen);
        if is_refused && matches!(status.state, Waiting | Reading) {
            // During a reading `entries` counts what that found, not the files kept from before.
            status.entries = usize::from(self.read_before.contains(chosen));
            status.state = PrivacyRefused;
        }
        Some(status)
    }

    /// Whether the first reading of any folder waits or runs that may bring files: not of one that
    /// the system still refuses.
    fn has_first_reading(&self) -> bool {
        let mut folders = self.folders.iter();
        folders.any(|status| !status.is_still_refused && self.is_first_reading(&status.chosen))
    }

    fn set_picker_failed(&mut self, failed: bool, cx: &mut Context<Self>) {
        if self.picker_failed != failed {
            self.picker_failed = failed;
            cx.notify();
        }
    }

    /// Reads all folders of the file search again.
    pub fn refresh_folders(&mut self) {
        // Small folders may be read before the first look at their states.
        self.is_reading = !self.folders.is_empty();
        self.files.refresh_now();
    }

    /// Reads again the folders that are old or quick to read; returns at once and shows nothing.
    fn refresh_old_folders(&self) {
        self.files.refresh();
    }

    /// Reads again the folders that were not read just now, and shows nothing of it. True when that
    /// is under way: the model wakes its observers when it ends, whether or not a folder was due.
    fn look_again(&mut self) -> bool {
        self.is_looking_again = self.files.look_again();
        self.is_looking_again
    }

    /// [`Self::refresh_old_folders`], which reads a folder too that is refused no more, itself or
    /// one below it; nothing when none was refused and no first reading waits or runs, which tells
    /// what it was refused only at its end.
    fn refresh_refused_folders(&self) {
        use crate::service::files::roots::FolderState::PrivacyRefused;
        let mut folders = self.folders.iter();
        let is_due = folders.any(|status| {
            status.state == PrivacyRefused
                || !status.refused.is_empty()
                || self.is_first_reading(&status.chosen)
        });
        if is_due {
            self.refresh_old_folders();
        }
    }

    /// Stops the reading of the folder `chosen`.
    pub fn stop_reading(&self, chosen: &std::path::Path) {
        self.files.stop_reading(chosen);
    }

    /// The height a section of `layout` wants at `width` before its view exists.
    fn first_height(&self, layout: Layout, width: f32, cx: &App) -> f32 {
        let now = self.launcher.unix_now();
        let snapshot = self.launcher.snapshot();
        let (actions, asked) = (offered(cx), Asked::plain(Filter::default(), ""));
        let files = FileAnswer::default();
        let tiles = logic::tiles(&snapshot, &actions, &files, &snapshot.usage, &asked, now);
        let state = logic::state_line(&snapshot, FileState::Ready, &asked, &tiles, &[]);
        let rows = logic::rows(&tiles, layout.columns(width), &[], tiles.len(), state);
        let text_system = WindowTextSystem::new(cx.text_system().clone());
        let chip_rows = logic::chip_rows(&chip_widths(&text_system, cx), tokens::GAP, width);
        let refused =
            self.refused_content(self.file_state(cx), asked.filter, width, &text_system, cx);
        logic::section_height(&rows, layout, chip_rows, false, false, 0) + refused::room(refused)
    }

    /// Opens the app `key`, named `title`, and keeps its failure, if any, for the attention
    /// items; goes on when the section is closed.
    fn open(&mut self, key: &str, title: String, cx: &mut Context<Self>) {
        let opening = self.launcher.open(key);
        cx.spawn(async move |model, cx| {
            // Cancelled: the feature was turned off.
            let Ok(result) = opening.await else { return };
            let _ = model.update(cx, |model, cx| {
                if let Some(failed) = logic::fails(&result) {
                    model.settle(Ran::App, title, failed, cx);
                }
            });
        })
        .detach();
    }

    /// Counts the action `id` when it `succeeded`, else keeps its failure.
    fn ran(&mut self, id: &str, title: String, succeeded: bool, cx: &mut Context<Self>) {
        if succeeded {
            self.launcher.count_action(id);
        }
        self.settle(Ran::Action, title, !succeeded, cx);
    }

    /// Keeps the failure of what the user ran last, or forgets the earlier one after a success.
    fn settle(&mut self, ran: Ran, title: String, failed: bool, cx: &mut Context<Self>) {
        self.failures += u64::from(failed);
        let number = self.failures;
        self.failed = failed.then_some(Failure { ran, title, number });
        cx.notify();
    }

    /// The icon of the app `key`, loaded the first time it is asked for.
    fn icon(&mut self, key: &str, cx: &mut Context<Self>) -> Option<Arc<Image>> {
        if let Some(icon) = self.icons.get(key) {
            return icon.clone();
        }
        self.icons.insert(key.to_string(), None);
        let key = key.to_string();
        cx.spawn(async move |model, cx| {
            let app = AppId::parse(&key);
            let png = cx
                .background_executor()
                .spawn(async move { toolcrab_platform::installed_app(&app, ICON_PIXELS)?.icon_png })
                .await;
            let Some(png) = png else { return };
            let image = Arc::new(Image::from_bytes(ImageFormat::Png, png));
            let _ = model.update(cx, |model, cx| {
                model.icons.insert(key, Some(image));
                cx.notify();
            });
        })
        .detach();
        None
    }
}

/// The section for `presentation`. `model` is the app's one `LauncherModel`; `close` closes the
/// window it is shown in.
pub fn section(
    model: Entity<LauncherModel>,
    close: CloseSection,
    presentation: Presentation,
    window: &mut Window,
    cx: &mut App,
) -> Section {
    let view = cx.new(|cx| LauncherSection::new(model, close, presentation, window, cx));
    let height_view = view.clone();
    let focus_view = view.clone();
    Section {
        id: crate::ID,
        title_key: toolcrab_ui::key!("launcher.section.title"),
        icon: Lucide::LayoutGrid.into(),
        view: view.into(),
        height: Rc::new(move |cx| height_view.read(cx).height()),
        focus: Rc::new(move |window, cx| {
            focus_view.update(cx, |section, cx| section.focus_field(window, cx));
        }),
        preferred_width: None,
    }
}

/// The section view: the search field and the filter chips, then the headings and tiles with one
/// selected tile.
pub struct LauncherSection {
    model: Entity<LauncherModel>,
    close: CloseSection,
    presentation: Presentation,
    layout: Layout,
    search: Entity<InputState>,
    /// The search field's placeholder as last set, set again when the filter, `file_state` or the
    /// language changes.
    placeholder: String,
    filter: Filter,
    /// The text of the field.
    query: String,
    /// What `query` asks for under `filter`, as [`Self::read_field`] last understood it.
    asked: Asked,
    /// What `tiles` was made from, with `actions`.
    snapshot: Arc<Snapshot>,
    actions: Vec<Action>,
    /// The usage the tiles are ordered by, as it was when the section opened or the query or
    /// the filter last changed: what the user runs since then moves no tile.
    usage: Usage,
    /// The last answer to a request of this section, and the number of its newest request.
    answer: FileAnswer,
    /// The number of its newest request for the files to go on with, or of a newer one of another
    /// section whose answer it took.
    newest_recent: u64,
    /// `LauncherModel::index` when the files were last asked for.
    asked_index: Weak<FileIndex>,
    /// When it last had the folders looked at again because a text found no file; `None` after an
    /// opening, and once the user asks for something [`LOOK_GAP`] later.
    looked_at: Option<Instant>,
    /// That look has not ended: a file may still come.
    is_looking_again: bool,
    /// Whether files to go on with may be offered, by the settings and `file_state`, as last looked
    /// at. While they may not, `answer` holds none.
    offers_recent: bool,
    /// As last looked at.
    file_state: FileState,
    /// `LauncherModel::has_first_reading` as last looked at.
    has_first_reading: bool,
    /// `LauncherModel::readings` when the files were last asked for or that number last looked at.
    readings: u64,
    card: card::Card,
    /// The lines of the text that says where files were searched, as last measured, also before it
    /// shows; 0 without one.
    searched_lines: usize,
    /// What the notice about folders the system refuses holds, as last measured.
    refused_content: refused::Content,
    /// The folders the notice named when last measured, none without it. `None` after an opening or
    /// another filter: the next change of the notice is the user's doing.
    refused_seen: Option<Vec<std::path::PathBuf>>,
    /// The focus of the notice's buttons: to the system's settings, and to stop the search.
    refused_focus: [FocusHandle; 2],
    /// Of the whole card that offers folders; the keyboard is in one of its controls.
    card_focus: FocusHandle,
    picture: picture::PanePicture,
    tiles: Vec<Tile>,
    /// The index of the selected tile; 0 without tiles.
    selected: usize,
    /// Whether the first file is to be selected when the answer for the time or mass that the user
    /// chose is there, as the user selected no other tile since.
    awaits_first_file: bool,
    /// [`Rows::wheel_moves`] when the user chose it: a turn of the wheel after that stands.
    wheel_moves: usize,
    /// The column of the last selected tile that had one: the arrows go on in it past the files.
    column: usize,
    rows: Rows<Row>,
    /// The focus of the control in each heading of files that has one, of those drawn so far.
    heading_focus: Vec<(FileHeading, FocusHandle)>,
    /// The focus of the chips of what was understood, by [`files::Part`].
    understood_focus: [FocusHandle; 2],
    /// The focus of each bar in the strip of times as last drawn.
    bar_focus: Vec<(Period, FocusHandle)>,
    strip_scroll: ScrollHandle,
    /// The bar with the keyboard and the chosen one, each with its index, as last drawn. While none
    /// of it changes the strip stays where the user scrolled it.
    focused_bar: Option<Period>,
    focused_bar_index: Option<usize>,
    chosen_bar: Option<(Period, usize)>,
    columns: usize,
    /// The rows the filter chips take at `width`.
    chip_rows: usize,
    /// The section's width, measured at paint.
    width: Rc<Cell<f32>>,
    /// The state gpui keeps while the section is drawn frame after frame; another one tells
    /// that the section was opened, also by the pointer or by going back to its tab.
    shown: Option<EntityId>,
    /// Whether this opening has not chosen the offered folders yet (`choose_for_user`).
    awaits_user: bool,
    /// The tiles held after the last open or action, after the user asked for the files of a time
    /// or a mass or pressed a chip of what was understood, or after the list or the notice above it
    /// changed by itself.
    guard: Guard,
    /// Whether the system takes a file that is dragged out of the window.
    can_drag_out: bool,
    /// The last drag this section started. It upgrades as long as that lasts, also while the
    /// system owns it.
    drag: WeakEntity<files::DraggedName>,
    /// The last key-down of Enter, until its release.
    enter_down_at: Option<Instant>,
    phrase: Phrase,
    /// Why the last phrase gave no text, until the next typing, click on the microphone or
    /// opening.
    phrase_reason: Option<String>,
    /// The lines the phrase's text took when last drawn; 0 without one.
    phrase_lines: usize,
    /// Ends the listening and the drag and lets go of the picture once the section is no longer
    /// drawn (`shown` goes).
    _hidden: Option<Subscription>,
    _subscriptions: Vec<Subscription>,
}

impl LauncherSection {
    fn new(
        model: Entity<LauncherModel>,
        close: CloseSection,
        presentation: Presentation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let file_state = model.read(cx).file_state(cx);
        let placeholder = placeholder(Filter::default(), file_state);
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder.clone()));
        let mut subscriptions = vec![
            cx.observe(&model, |this, model, cx| {
                // An icon that came changes no tile.
                let snapshot = model.read(cx).launcher.snapshot();
                if !Arc::ptr_eq(&snapshot, &this.snapshot) {
                    this.follow_list(cx);
                }
                this.follow_answer(cx);
                cx.notify();
            }),
            cx.subscribe(&search, |this, search, event: &InputEvent, cx| {
                // Only the user's change comes here: `set_value` emits none.
                if matches!(event, InputEvent::Change) {
                    this.end_phrase(cx);
                    let query = search.read(cx).value().to_string();
                    this.search_for(query, cx);
                }
            }),
        ];
        // The user may come back from the system's settings.
        subscriptions.push(cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.model.read(cx).refresh_refused_folders();
            }
        }));
        let this = cx.weak_entity();
        let on_change: OnChange = Rc::new(move |cx| {
            let _ = this.update(cx, |this, cx| {
                if this.follow_actions(cx) {
                    cx.notify();
                }
            });
        });
        let uis = cx.try_global::<UiRegistry>().cloned().unwrap_or_default();
        for ui in uis.iter() {
            subscriptions.extend(ui.observe_quick(on_change.clone(), cx));
        }
        if let Some(source) = phrase::source(cx) {
            let this = cx.weak_entity();
            let on_change = Rc::new(move |cx: &mut App| {
                let _ = this.update(cx, |_, cx| cx.notify());
            });
            subscriptions.extend(source.observe(on_change, cx));
        }
        subscriptions.push(cx.on_release(|this, cx| {
            this.phrase.cancel(cx);
            this.leave_picture(cx);
            this.leave_drag(cx);
        }));
        let width = host::expected_width(cx, presentation, None);
        let layout = Layout::of(presentation);
        let widths = chip_widths(window.text_system(), cx);
        let refused_content = model.read(cx).refused_content(
            file_state,
            Filter::default(),
            width,
            window.text_system(),
            cx,
        );
        let mut section = Self {
            model,
            close,
            presentation,
            layout,
            search,
            placeholder,
            filter: Filter::default(),
            query: String::new(),
            asked: Asked::plain(Filter::default(), ""),
            snapshot: Arc::default(),
            actions: offered(cx),
            usage: Usage::default(),
            answer: FileAnswer::default(),
            newest_recent: 0,
            asked_index: Weak::new(),
            looked_at: None,
            is_looking_again: false,
            offers_recent: false,
            file_state,
            has_first_reading: false,
            readings: 0,
            card: card::Card::default(),
            searched_lines: 0,
            refused_content,
            refused_seen: None,
            refused_focus: [cx.focus_handle(), cx.focus_handle()],
            card_focus: cx.focus_handle(),
            picture: Default::default(),
            tiles: Vec::new(),
            selected: 0,
            column: 0,
            rows: Rows::new(px(layout.tile_height() + logic::TILE_GAP)),
            heading_focus: Vec::new(),
            understood_focus: [cx.focus_handle(), cx.focus_handle()],
            bar_focus: Vec::new(),
            awaits_first_file: false,
            wheel_moves: 0,
            strip_scroll: ScrollHandle::new(),
            focused_bar: None,
            focused_bar_index: None,
            chosen_bar: None,
            columns: layout.columns(width),
            chip_rows: logic::chip_rows(&widths, tokens::GAP, width),
            width: Rc::new(Cell::new(width)),
            shown: None,
            awaits_user: false,
            guard: Guard::default(),
            can_drag_out: toolcrab_platform::capabilities().drag_out.usable(),
            drag: WeakEntity::new_invalid(),
            enter_down_at: None,
            phrase: Phrase::default(),
            phrase_reason: None,
            phrase_lines: 0,
            _hidden: None,
            _subscriptions: subscriptions,
        };
        section.read_field(cx);
        section.sort(cx);
        section
    }

    fn height(&self) -> f32 {
        logic::section_height(
            self.rows.keys(),
            self.layout,
            self.chip_rows,
            self.has_understood(),
            self.has_strip(),
            self.phrase_lines,
        ) + refused::room(self.refused_content)
    }

    fn phrase_line(&self, cx: &App) -> Option<String> {
        logic::phrase_line(self.phrase.mic(cx), self.phrase_reason.as_deref())
    }

    /// Counts the lines of the phrase's text at the section's width.
    fn measure_phrase(&mut self, window: &mut Window, cx: &App) {
        let lines = self.phrase_line(cx).map_or(0, |text| {
            let size = px(tokens::TEXT_BODY);
            let lines = toolcrab_ui::wrapped_lines(&text, size, self.width.get(), window);
            lines.clamp(1, logic::PHRASE_LINES)
        });
        if lines != self.phrase_lines {
            self.phrase_lines = lines;
            // For the island, which read this section's height before.
            window.request_animation_frame();
        }
    }

    /// Drops the phrase, also one that is heard now, and the reason of the last failure.
    fn end_phrase(&mut self, cx: &mut App) {
        self.phrase.cancel(cx);
        self.phrase_reason = None;
    }

    /// Searches for the phrase this section's microphone heard, or keeps why nothing came. Drops
    /// either while an input method composes text in the field: that is typing too, but the field
    /// emits no change until the text is committed. The new tiles are held: an Enter pressed now may
    /// be meant for those before.
    fn take_phrase(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(result) = self.phrase.take(cx) else {
            return;
        };
        let composing = self.is_composing(window, cx);
        match result {
            _ if composing => {}
            Ok(text) => {
                self.replace_text(text, window, cx);
                let keys = self.tiles.iter().map(|tile| tile.key.as_str());
                self.guard
                    .hold_replaced(keys, cx.background_executor().now());
            }
            Err(reason) => self.phrase_reason = Some(reason),
        }
        // For the island, which read this section's height before.
        window.request_animation_frame();
    }

    /// Whether an input method composes text in the field: `query` is not the field's text then.
    fn is_composing(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.search.update(cx, |search, cx| {
            search.marked_text_range(window, cx).is_some()
        })
    }

    /// Puts `text` in the field and searches for it.
    fn replace_text(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        // `set_value` emits no change event.
        self.search
            .update(cx, |search, cx| search.set_value(text, window, cx));
        let query = self.search.read(cx).value().to_string();
        self.search_for(query, cx);
    }

    fn click_mic(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_field(window, cx);
        self.phrase_reason = self.phrase.click(cx).err();
        cx.notify();
    }

    /// Takes the actions offered now; true when they changed, and the tiles with them.
    fn follow_actions(&mut self, cx: &App) -> bool {
        let actions = offered(cx);
        let changed = actions != self.actions;
        if changed {
            self.actions = actions;
            self.follow_list(cx);
        }
        changed
    }

    /// Makes the tiles again from the launcher's list and the actions, each where it was, and
    /// fits the selection. The first list of apps is ordered anew.
    fn follow_list(&mut self, cx: &App) {
        let snapshot = self.model.read(cx).launcher.snapshot();
        let ended = logic::first_scan_ended(&self.snapshot, &snapshot);
        self.snapshot = snapshot;
        if ended {
            self.usage = self.snapshot.usage.clone();
        }
        let mut tiles = self.fresh_tiles(cx);
        if !ended || !self.query.trim().is_empty() {
            tiles = logic::in_place(&self.tiles, tiles, &self.snapshot, &self.actions);
        }
        self.replace_tiles(tiles, cx);
    }

    /// Shows `tiles` instead of those before, without the user's doing: holds the ones not seen at
    /// their places and keeps the selection. A tile that is selected only now was not moved to.
    fn replace_tiles(&mut self, tiles: Vec<Tile>, cx: &App) {
        self.picture.has_moved &= !self.tiles.is_empty()
            && !tiles.is_empty()
            && !logic::selection_replaced(&self.tiles, self.selected, &tiles);
        let head = logic::files_head(&tiles, &self.answer, &self.asked, self.file_state);
        let bare_at = logic::bare_head_place(&tiles, &self.answer, &self.asked);
        let rows = logic::rows(&tiles, self.columns, &head, bare_at, None);
        let old_rows = self.rows.keys();
        let keys = logic::keys_to_hold(&self.tiles, old_rows, self.selected, &tiles, &rows);
        self.guard
            .hold_replaced(keys, cx.background_executor().now());
        self.selected = logic::kept_selection(&self.tiles, self.selected, &tiles);
        self.tiles = tiles;
        self.lay_out();
        if self.awaits_first_file && self.answer.wanted().is_some() {
            self.awaits_first_file = !self.answer.is_for(&self.asked.name);
            let is_free = self.rows.wheel_moves() == self.wheel_moves;
            if self.select_first_file() && is_free && self.show_first_file() {
                // The apps above the files keep their rows but not their places on the screen.
                self.guard.hold_every(cx.background_executor().now());
            }
        }
    }

    /// Orders the tiles anew, by the usage so far, and selects the first. Only for a list the user
    /// asked for: it ends the hold of one that changed by itself.
    fn sort(&mut self, cx: &App) {
        self.order(cx);
        self.rows.to_top();
    }

    /// [`Self::sort`] for files the user narrowed to those of a time or a mass: among other matches
    /// it selects the first of them and shows it. When they come only with the answer that is done
    /// then, and the list keeps its place until it is there.
    fn sort_narrowed(&mut self, cx: &App) {
        if self.filter != Filter::All {
            return self.sort(cx);
        }
        self.order(cx);
        self.awaits_first_file = !self.answer.is_for(&self.asked.name);
        self.wheel_moves = self.rows.wheel_moves();
        if self.select_first_file() {
            self.show_first_file();
        }
    }

    /// Selects the first file; false without one.
    fn select_first_file(&mut self) -> bool {
        let Some(first) = self.tiles.iter().position(Tile::is_file) else {
            return false;
        };
        self.selected = first;
        true
    }

    /// Brings the selected file into view: moves nothing while the rows from the strip of times to
    /// it are there, else puts the name of the files at the top. True when it scrolled.
    fn show_first_file(&self) -> bool {
        let rows = self.rows.keys();
        let place = |row| rows.iter().position(|other| *other == row);
        let Some(name) = place(Row::Heading(Group::Files)) else {
            return false;
        };
        let Some(file) = logic::row_of(rows, self.selected) else {
            return false;
        };
        let start = place(Row::Strip).unwrap_or(name);
        let last = rows.len() - 1;
        let gap = |row: usize| match row == last {
            true => 0.0,
            false => logic::row_gap(&rows[row]),
        };
        let heights = rows.iter().enumerate();
        let heights = heights.map(|(at, row)| logic::row_height(row, self.layout) + gap(at));
        let heights: Vec<_> = heights.map(px).collect();
        self.rows.show(start..=file, name, &heights, px(gap(file)))
    }

    /// [`Self::sort`] without the scrolling.
    fn order(&mut self, cx: &App) {
        self.awaits_first_file = false;
        self.guard.release_replaced();
        self.snapshot = self.model.read(cx).launcher.snapshot();
        self.usage = self.snapshot.usage.clone();
        self.file_state = self.model.read(cx).file_state(cx);
        self.has_first_reading = self.model.read(cx).has_first_reading();
        self.readings = self.model.read(cx).readings;
        let now = cx.background_executor().now();
        self.looked_at
            .take_if(|at| now.duration_since(*at) > LOOK_GAP);
        self.ask_files(cx);
        self.tiles = self.fresh_tiles(cx);
        self.selected = 0;
        self.column = 0;
        self.lay_out();
    }

    /// Understands the text of the field anew. The time it names becomes the chosen one when that
    /// is all of what the words mean, else none is: [`Self::ask_files`] asks for the whole time
    /// then. Either takes the place of what the user chose for the text or the filter before; one
    /// chosen after that stays until the next call. To be followed by [`Self::sort`].
    fn read_field(&mut self, cx: &App) {
        let times = Times::at(self.model.read(cx).launcher.unix_now(), utc_offset);
        self.asked = Asked::new(self.filter, &self.query, &times);
        self.answer.only = self.asked.wanted_period();
        self.answer.mass = None;
        // Else `ask_files` would take the time for one of an earlier day.
        self.answer.times = times;
    }

    fn fresh_tiles(&self, cx: &App) -> Vec<Tile> {
        let now = self.model.read(cx).launcher.unix_now();
        logic::tiles(
            &self.snapshot,
            &self.actions,
            &self.answer,
            &self.usage,
            &self.asked,
            now,
        )
    }

    fn lay_out(&mut self) {
        let asked = &self.asked;
        let files = match self.file_state {
            // A file that is not found may be in a folder that is still read.
            FileState::Ready if self.has_first_reading => FileState::Reading,
            state => state,
        };
        let head = logic::files_head(&self.tiles, &self.answer, asked, self.file_state);
        let state = logic::state_line(&self.snapshot, files, asked, &self.tiles, &head);
        // The line would else show until the section is drawn, which asks for the look.
        let is_looking_again = self.is_looking_again || self.wants_look();
        let state = logic::settled_line(state, files, &self.answer, asked, is_looking_again);
        let bare_at = logic::bare_head_place(&self.tiles, &self.answer, asked);
        let mut rows = logic::rows(&self.tiles, self.columns, &head, bare_at, state);
        if logic::shows_searched(state, files, asked) && self.searched_lines > 0 {
            rows.push(Row::Searched {
                lines: self.searched_lines,
            });
        }
        if logic::shows_card(files, asked, &self.tiles, self.card.folders) {
            rows.push(self.card.row());
        }
        self.rows.sync(rows);
    }

    /// Lists what `query`, the new text of the field, asks for.
    fn search_for(&mut self, query: String, cx: &mut Context<Self>) {
        // The user goes on with another search.
        self.model.update(cx, |model, _| model.kept_search = None);
        self.query = query;
        self.read_field(cx);
        self.picture.has_moved = false;
        self.phrase_reason = None;
        self.strip_to_start();
        self.sort(cx);
        cx.notify();
    }

    /// Lists what `filter` lets through, for the same query, which may say more or less under it,
    /// and gives the field the keyboard.
    fn choose(&mut self, filter: Filter, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_field(window, cx);
        if filter != self.filter {
            self.filter = filter;
            self.refused_seen = None;
            self.read_field(cx);
            self.picture.has_moved = false;
            self.strip_to_start();
            self.sort(cx);
            cx.notify();
        }
    }

    fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.query.is_empty() {
            return;
        }
        // `set_value` emits no change event.
        self.search
            .update(cx, |search, cx| search.set_value("", window, cx));
        self.search_for(String::new(), cx);
    }

    fn focus_field(&self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.search.focus_handle(cx).is_focused(window) {
            self.search
                .update(cx, |search, cx| search.focus(window, cx));
        }
    }

    fn step(&mut self, step: Step, cx: &mut Context<Self>) {
        self.awaits_first_file = false;
        let column = logic::column_of(self.rows.keys(), self.selected);
        self.column = column.unwrap_or(self.column);
        self.selected = logic::moved(self.rows.keys(), self.selected, self.column, step);
        self.picture.has_moved = true;
        match logic::row_of(self.rows.keys(), self.selected) {
            // The headings above the first tile show with it.
            Some(row) if logic::is_first_line(self.rows.keys(), row) => self.rows.to_top(),
            Some(row) => self.rows.reveal(row),
            None => {}
        }
        cx.notify();
    }

    /// Opens `tile`'s app, does `file_use` with its file or runs its action, unless the guard holds
    /// it; to open a mass of files is to list them. A panel closes first, the main window stays; a
    /// toggle leaves everything as it is, so it holds only itself. Nothing for [`FileUse::Reveal`]
    /// on a tile that is not a file.
    fn open(&mut self, tile: Tile, file_use: FileUse, window: &mut Window, cx: &mut Context<Self>) {
        if file_use == FileUse::Reveal && !matches!(tile.kind, TileKind::File(_)) {
            return;
        }
        let now = cx.background_executor().now();
        if self.guard.holds(&tile.key, now) {
            return;
        }
        if file_use == FileUse::Open && self.spread(&tile, window, cx) {
            return;
        }
        let stays = tile.stays();
        if stays {
            self.guard.hold(&tile.key, now);
        } else {
            self.guard.hold_every(now);
            host::close_before(self.presentation, crate::OPEN, cx);
        }
        match tile.kind {
            TileKind::Action(action) => self.run(action, cx),
            TileKind::App => self
                .model
                .update(cx, |model, cx| model.open(&tile.key, tile.title, cx)),
            TileKind::File(file) => self.use_file(tile.key, &file, file_use, cx),
        }
        if !stays {
            self.end_phrase(cx);
            self.clear(window, cx);
        } else if self.follow_actions(cx) {
            cx.notify();
        }
    }

    /// Runs `action` as the user. Its result goes to the model: the section may be gone by then.
    fn run(&self, action: Action, cx: &mut Context<Self>) {
        let uis = cx.try_global::<UiRegistry>().cloned().unwrap_or_default();
        let model = self.model.clone();
        let (id, title) = (action.id.clone(), action.title.to_string());
        let done = Box::new(move |succeeded, cx: &mut App| {
            model.update(cx, |model, cx| model.ran(&id, title, succeeded, cx));
        });
        uis.run(action, self.presentation, done, cx);
    }

    /// Notes a key-down of Enter; true when it begins a press, false when it repeats a held key.
    fn enter_pressed(&mut self, is_held: bool, cx: &App) -> bool {
        let now = cx.background_executor().now();
        let last = self.enter_down_at.replace(now);
        !is_repeat(is_held, last, now)
    }

    /// Ends the drag of a file, else the listening, else goes back from the files of one mass to
    /// those listed before, else from those of one time, also one the text names, to all times or
    /// to the whole stretch of time it names, else clears the search, else closes.
    fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if files::end_drag(&self.drag, window, cx) {
            cx.notify();
        } else if matches!(self.phrase.mic(cx), Mic::Listening | Mic::Decoding) {
            self.end_phrase(cx);
            cx.notify();
        } else if self.answer.mass.is_some() {
            self.show_only(self.answer.only, window, cx);
        } else if self.answer.only.is_some() {
            self.show_only(None, window, cx);
        } else if self.query.is_empty() {
            (self.close)(window, cx);
        } else {
            self.clear(window, cx);
        }
    }

    fn render_row(&mut self, row: usize, cx: &mut Context<Self>) -> AnyElement {
        let last = row + 1 == self.rows.len();
        match self.rows.keys().get(row).cloned() {
            Some(Row::Heading(group)) => heading(group).into_any_element(),
            Some(Row::FileHeading(heading)) => self.render_file_heading(heading, cx),
            Some(Row::Understood) => div()
                .when(!last, |row| row.pb(px(tokens::GAP)))
                .child(self.render_understood(cx))
                .into_any_element(),
            Some(Row::Strip) => self.render_strip(cx),
            Some(Row::Tiles(tiles)) => self.render_tiles(tiles, last, cx),
            Some(Row::File(tile)) => self.render_file(tile, last, cx),
            Some(Row::State(line)) => self.render_state(line, cx),
            Some(Row::Searched { lines }) => self.render_searched(lines, cx),
            Some(Row::Card { lines, .. }) => self.render_card(lines, cx),
            None => div().into_any_element(),
        }
    }

    /// `last`: no row follows.
    fn render_tiles(
        &mut self,
        tiles: Range<usize>,
        last: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // A last row that is not full keeps its tiles as wide as the others.
        let empty = self.columns.saturating_sub(tiles.len());
        h_flex()
            .w_full()
            .gap(px(logic::TILE_GAP))
            .when(!last, |this| this.pb(px(logic::TILE_GAP)))
            .children(tiles.map(|index| self.render_tile(index, cx)))
            .children((0..empty).map(|_| tile_box(self.layout).into_any_element()))
            .into_any_element()
    }

    fn render_tile(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let tile = self.tiles[index].clone();
        let image = match tile.kind {
            TileKind::App => self.model.update(cx, |model, cx| model.icon(&tile.key, cx)),
            TileKind::Action(_) | TileKind::File(_) => None,
        };
        let title = SharedString::from(tile.title.clone());
        let id = format!("launcher-{:?}-{}", tile.group, tile.key);
        let theme = cx.theme();
        let (hover, outline) = (theme.list_hover, theme.foreground);
        let toggle = tile.action().and_then(|action| action.toggle.as_ref());
        let state_color = match toggle {
            Some(toggle) if toggle.on => theme.primary,
            _ => theme.muted_foreground,
        };
        let (title_id, word_id) = (format!("{id}-title"), format!("{id}-state"));
        let word = tile.state_word().map(|word| {
            div()
                .debug_selector(|| word_id)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(state_color)
                .child(word.to_string())
        });
        let icon_size = match self.layout {
            Layout::Grid => ICON_SIZE,
            Layout::List => LINE_ICON_SIZE,
        };
        let icon = match image {
            Some(image) => img(image)
                .size(px(icon_size))
                .flex_none()
                .object_fit(ObjectFit::Contain)
                .into_any_element(),
            None => Icon::from(tile.action().map_or(Lucide::AppWindow, |a| a.icon))
                .size(px(icon_size))
                .flex_none()
                .text_color(state_color)
                .into_any_element(),
        };
        let text = match self.layout {
            Layout::Grid => div()
                .w_full()
                .text_center()
                .text_size(px(NAME_SIZE))
                .line_height(px(NAME_LINE))
                .child(
                    div()
                        .debug_selector(|| title_id)
                        .line_clamp(tile.title_lines())
                        .text_ellipsis()
                        .child(title.clone()),
                )
                // Outside the title's clamp, which would let it take as many lines.
                .children(word.map(|word| word.truncate())),
            Layout::List => h_flex()
                .flex_1()
                .min_w_0()
                .gap_3()
                .text_size(px(LINE_NAME_SIZE))
                .child(div().flex_1().min_w_0().truncate().child(title.clone()))
                .children(word.map(|word| word.flex_none())),
        };
        tile_box(self.layout)
            .debug_selector(|| id.clone())
            .id(SharedString::from(id))
            .role(Role::Button)
            .aria_label(tile.label())
            .items_center()
            .rounded(px(tokens::RADIUS_CONTROL))
            .cursor_pointer()
            .when(index == self.selected, |this| {
                this.border_color(theme.primary).bg(theme.accent)
            })
            .hover(move |style| style.border_color(outline).bg(hover))
            .child(icon)
            .child(text)
            .tooltip(move |window, cx| {
                Tooltip::new(toolcrab_ui::tooltip::text(&title)).build(window, cx)
            })
            .on_click(cx.listener(move |this, event, window, cx| {
                this.click(&tile, FileUse::Open, event, window, cx);
            }))
            .into_any_element()
    }

    fn click(
        &mut self,
        tile: &Tile,
        file_use: FileUse,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A slow double click outlasts the guard, and another tile may be here by then.
        // 0 is a first click too: macOS counts so the release of a long press.
        if event.click_count() <= 1 {
            self.open(tile.clone(), file_use, window, cx);
        }
    }

    /// The microphone button at the right end of the search field.
    fn render_mic(&self, mic: Mic, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let (icon, label) = logic::mic_button(mic)?;
        let button = labelled_icon_button("launcher-mic", icon, label.clone())
            .debug_selector(|| "launcher-mic".into())
            .small()
            .size(px(MIC_SIZE))
            .tooltip(toolcrab_ui::tooltip::text(label))
            .tab_stop(true)
            .loading(mic == Mic::Decoding)
            .when(mic == Mic::Listening, |button| button.danger())
            .on_click(cx.listener(|this, _, window, cx| this.click_mic(window, cx)));
        Some(Self::keeping_keyboard(button, cx))
    }

    /// What the microphone does or why the last phrase gave no text, cut to `PHRASE_LINES`
    /// lines; the tooltip has all of it.
    fn render_phrase_line(&self, mic: Mic, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let text = SharedString::from(self.phrase_line(cx)?);
        let theme = cx.theme();
        let color = match mic {
            Mic::Listening | Mic::Decoding => theme.foreground,
            _ => theme.danger,
        };
        Some(
            div()
                .debug_selector(|| "launcher-phrase-line".into())
                .id("launcher-phrase-line")
                .role(Role::Status)
                .aria_label(text.clone())
                .flex_none()
                .h(px(logic::phrase_height(self.phrase_lines)))
                .line_height(px(logic::PHRASE_LINE_HEIGHT))
                .text_size(px(tokens::TEXT_BODY))
                .text_color(color)
                .overflow_hidden()
                .line_clamp(logic::PHRASE_LINES)
                .text_ellipsis()
                .child(text.clone())
                .tooltip(move |window, cx| {
                    Tooltip::new(toolcrab_ui::tooltip::text(&text)).build(window, cx)
                }),
        )
    }

    /// The chips, each as wide as `widths` tells and never wider than the section; those that do
    /// not fit go on in another row. The chosen one is filled and bold. A width after those of
    /// `Filter::ALL` is that of the refresh button.
    fn render_chips(&self, widths: &[f32], cx: &Context<Self>) -> impl IntoElement + use<> {
        let locale = shown_locale(cx);
        let chips = Filter::ALL.iter().zip(widths).map(|(&filter, &width)| {
            let chosen = filter == self.filter;
            let id = format!("launcher-filter-{filter:?}");
            let selector = id.clone();
            let name = SharedString::from(filter_name(filter, &locale));
            let weight = match chosen {
                true => FontWeight::BOLD,
                false => FontWeight::NORMAL,
            };
            let chip = Button::new(SharedString::from(id))
                .debug_selector(|| selector)
                .accessibility_label(name.clone())
                .child(div().font_weight(weight).child(name))
                .large()
                .h(px(logic::CHIP_HEIGHT))
                .w(px(width))
                .max_w_full()
                .px(px(CHIP_PADDING))
                .toggled(chosen)
                .tab_stop(true)
                .on_click(cx.listener(move |this, _, window, cx| this.choose(filter, window, cx)));
            match chosen {
                true => chip.primary(),
                false => chip.outline(),
            }
        });
        h_flex()
            .flex_none()
            .flex_wrap()
            .gap(px(tokens::GAP))
            .children(chips)
            .children(
                widths
                    .get(Filter::ALL.len())
                    .map(|&width| self.render_refresh(width, cx)),
            )
    }

    /// The button that reads all folders again; while they are read it says so and does nothing.
    fn render_refresh(&self, width: f32, cx: &Context<Self>) -> impl IntoElement + use<> {
        let is_reading = self.model.read(cx).is_reading();
        let label = logic::refresh_label(is_reading);
        let button = labelled_icon_button("launcher-refresh", Lucide::RefreshCw, label.clone())
            .debug_selector(|| match is_reading {
                true => "launcher-refresh-reading".into(),
                false => "launcher-refresh".into(),
            })
            .small()
            .w(px(width))
            .h(px(logic::CHIP_HEIGHT))
            .tooltip(toolcrab_ui::tooltip::text(label))
            .tab_stop(true)
            .loading(is_reading)
            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx)));
        Self::keeping_keyboard(button, cx)
    }

    /// Around a button that may be loading: a press on such a one never reaches the section, which
    /// gives the field the keyboard after any other press.
    fn keeping_keyboard(button: Button, cx: &Context<Self>) -> Div {
        let press = cx.listener(|this, _, window, cx| {
            this.focus_field(window, cx);
            window.prevent_default();
        });
        div()
            .flex_none()
            .capture_any_mouse_down(press)
            .child(button)
    }

    /// Reads all folders again unless they are being read, and asks again for a picture that did
    /// not come. The keyboard stays where it is: on the field a second Enter would open the
    /// selected tile.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.forget_no_picture(cx);
        self.model.update(cx, |model, cx| {
            // The button may be drawn from before the reading began.
            if !model.is_reading() {
                model.refresh_folders();
                cx.notify();
            }
        });
    }

    /// The state line, with "Try again" after a failed scan.
    fn render_state(&self, line: StateLine, cx: &Context<Self>) -> AnyElement {
        let text = match line {
            StateLine::Looking => t!("launcher.section.loading"),
            StateLine::Failed => t!("launcher.section.failed"),
            StateLine::NoMatch(Filter::All) => t!("launcher.section.no_matches_all"),
            StateLine::NoMatch(Filter::Apps) => t!("launcher.section.no_matches"),
            StateLine::NoMatch(Filter::Actions) => t!("launcher.section.no_matches_actions"),
            StateLine::NoMatch(Filter::Files) => t!("launcher.section.no_matches_files"),
            StateLine::NoActions => t!("launcher.section.no_actions"),
            StateLine::FilesOff => t!("launcher.section.files_off"),
            StateLine::ReadingFolders => t!("launcher.section.files_reading"),
            StateLine::TypeForFiles => t!("launcher.section.files_type"),
        };
        v_flex()
            .debug_selector(|| "launcher-state".into())
            .h(px(tokens::EMPTY_STATE_HEIGHT))
            .flex_none()
            .gap_2()
            .items_center()
            .justify_center()
            .text_size(px(tokens::TEXT_BODY))
            .text_color(cx.theme().muted_foreground)
            .child(text)
            .when(line == StateLine::Failed, |this| {
                let launcher = self.model.read(cx).launcher.clone();
                this.child(
                    Button::new("launcher-try-again")
                        .label(t!("launcher.section.try_again"))
                        .on_click(move |_, _, _| launcher.refresh()),
                )
            })
            .into_any_element()
    }
}

/// Whether a key-down at `now` repeats a held key whose last key-down, not released since, was at
/// `last`. gpui's X11 client never sets `is_held`, so the time decides too.
fn is_repeat(is_held: bool, last: Option<Instant>, now: Instant) -> bool {
    is_held || last.is_some_and(|last| now.duration_since(last) < REPEAT_GAP)
}

/// The box of a tile, which places its icon and its text, and of the empty places in a row that
/// is not full: both take the same share of the row.
fn tile_box(layout: Layout) -> Div {
    let base = match layout {
        Layout::Grid => v_flex().p_1().gap_1(),
        Layout::List => h_flex().px_3().gap_3(),
    };
    base.flex_1()
        .min_w_0()
        .h(px(layout.tile_height()))
        .border_2()
        .border_color(gpui::transparent_black())
}

fn filter_name(filter: Filter, locale: &str) -> String {
    let key = match filter {
        Filter::All => key!("launcher.section.filter_all"),
        Filter::Apps => key!("launcher.section.filter_apps"),
        Filter::Actions => key!("launcher.section.filter_actions"),
        Filter::Files => key!("launcher.section.filter_files"),
    };
    i18n::text_in(locale, key, &[])
}

/// The language of the chips, the headings of files and the card that offers folders.
#[cfg(not(test))]
fn shown_locale(_: &App) -> String {
    i18n::locale()
}

/// The current locale belongs to the whole process, so to all tests that run now.
#[cfg(test)]
fn shown_locale(cx: &App) -> String {
    let own = cx.try_global::<tests::ShownLocale>();
    own.map_or_else(i18n::locale, |locale| locale.0.into())
}

/// The width of each chip of `Filter::ALL`: its name in bold, also while it is not chosen, so a
/// choice moves no chip. In the theme's font and size, as `Root` draws, so it needs no window.
fn chip_widths(text_system: &WindowTextSystem, cx: &App) -> [f32; Filter::ALL.len()] {
    let theme = cx.theme();
    let mut font = gpui::font(theme.font_family.clone());
    font.weight = FontWeight::BOLD;
    let locale = shown_locale(cx);
    Filter::ALL.map(|filter| {
        let name = filter_name(filter, &locale);
        let text = toolcrab_ui::line_width_in(&name, font.clone(), theme.font_size, text_system);
        text + 2.0 * (CHIP_PADDING + CHIP_OUTLINE)
    })
}

/// The search field's text while it is empty.
fn placeholder(filter: Filter, files: FileState) -> String {
    match filter {
        Filter::All if files.wants_folders() || files == FileState::Off => {
            t!("launcher.section.search_all_without_files")
        }
        Filter::All => t!("launcher.section.search_all"),
        Filter::Apps => t!("launcher.section.search"),
        Filter::Actions => t!("launcher.section.search_actions"),
        Filter::Files => t!("launcher.section.search_files"),
    }
}

/// The text of `heading` in `locale`, without its number; empty for a mass, whose name is in
/// [`FileAnswer::mass`].
fn file_heading_name(heading: FileHeading, locale: &str) -> String {
    let text = |key| i18n::text_in(locale, key, &[]);
    match heading {
        FileHeading::Mass => String::new(),
        FileHeading::Best => text(key!("launcher.section.files_best")),
        FileHeading::Recent => text(key!("launcher.section.files_recent")),
        FileHeading::Time(Period::Today) => text(key!("launcher.section.files_today")),
        FileHeading::Time(Period::Yesterday) => text(key!("launcher.section.files_yesterday")),
        FileHeading::Time(Period::PastWeek) => text(key!("launcher.section.files_past_week")),
        FileHeading::Time(Period::NoDate) => text(key!("launcher.section.files_no_date")),
        FileHeading::Time(Period::Year(year)) => year.to_string(),
        FileHeading::Time(Period::Month { month, year }) => {
            let month = text(month_key(month));
            let Some(year) = year else {
                return month;
            };
            let key = key!("launcher.section.files_month_year");
            i18n::text_in(locale, key, &[("month", &month), ("year", &year)])
        }
    }
}

/// The name of month `month` (1 to 12) as it stands alone.
fn month_key(month: i64) -> &'static str {
    match month {
        1 => key!("launcher.section.files_month.january"),
        2 => key!("launcher.section.files_month.february"),
        3 => key!("launcher.section.files_month.march"),
        4 => key!("launcher.section.files_month.april"),
        5 => key!("launcher.section.files_month.may"),
        6 => key!("launcher.section.files_month.june"),
        7 => key!("launcher.section.files_month.july"),
        8 => key!("launcher.section.files_month.august"),
        9 => key!("launcher.section.files_month.september"),
        10 => key!("launcher.section.files_month.october"),
        11 => key!("launcher.section.files_month.november"),
        _ => key!("launcher.section.files_month.december"),
    }
}

fn heading(group: Group) -> impl IntoElement {
    let text = match group {
        Group::MostUsed => t!("launcher.section.most_used"),
        Group::All => t!("launcher.section.all"),
        Group::Actions => t!("launcher.section.all_actions"),
        Group::Files | Group::WeakFiles => t!("launcher.section.files"),
        Group::Matches | Group::WeakMatches => String::new(),
    };
    div()
        .h(px(logic::HEADING_HEIGHT))
        .text_size(px(tokens::TEXT_BODY))
        .font_weight(FontWeight::SEMIBOLD)
        .child(text)
}

impl Render for LauncherSection {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shown = window.use_keyed_state("launcher-shown", cx, |_, _| ());
        if self.shown.replace(shown.entity_id()) != Some(shown.entity_id()) {
            self.model.read(cx).launcher.refresh();
            self.model.read(cx).refresh_old_folders();
            self.awaits_user = true;
            self.filter = Filter::default();
            self.refused_seen = None;
            (self.looked_at, self.is_looking_again) = (None, false);
            self.read_field(cx);
            self.end_phrase(cx);
            self.end_picture(Some(window), cx);
            self.picture.has_moved = false;
            self.end_old_drags(window, cx);
            self.strip_to_start();
            self._hidden = Some(cx.observe_release(&shown, |this, _, cx| {
                this.end_phrase(cx);
                this.leave_picture(cx);
                this.leave_drag(cx);
            }));
            self.sort(cx);
            // For the island, as below.
            window.request_animation_frame();
        }
        self.restore_search(window, cx);
        self.choose_for_user(window, cx);
        self.take_phrase(window, cx);
        self.measure_phrase(window, cx);
        let mic = self.phrase.mic(cx);
        // A changed setting only redraws. A section that is not drawn must not ask: its request
        // would take the place of that of the one the user sees.
        if self.follow_file_state(cx) | self.look_again(cx) {
            // For the island, as below.
            window.request_animation_frame();
        }
        self.measure_card(window, cx);
        self.measure_searched(window, cx);
        self.measure_refused(window, cx);
        let placeholder = placeholder(self.filter, self.file_state);
        if placeholder != self.placeholder {
            self.placeholder = placeholder.clone();
            self.search.update(cx, |search, cx| {
                search.set_placeholder(placeholder, window, cx)
            });
        }
        // What no signal tells: a feature turned on or off, or another language, only redraws.
        if self.follow_actions(cx) {
            // The next frame, for the island: it read this section's height before.
            window.request_animation_frame();
        }
        self.follow_strip(window, cx);
        self.follow_understood_focus(window, cx);
        self.follow_row_focus(window, cx);
        self.follow_refused_focus(window, cx);
        let understood = self.has_understood().then(|| self.render_understood(cx));
        let strip = self.has_strip().then(|| self.render_strip(cx));
        let columns = self.layout.columns(self.width.get());
        if columns != self.columns {
            self.columns = columns;
            self.lay_out();
        }
        let mut chip_widths = chip_widths(window.text_system(), cx).to_vec();
        if logic::shows_refresh(self.file_state, self.filter) {
            chip_widths.push(logic::CHIP_HEIGHT);
        }
        let chip_rows = logic::chip_rows(&chip_widths, tokens::GAP, self.width.get());
        if chip_rows != self.chip_rows {
            self.chip_rows = chip_rows;
            // For the island, as above.
            window.request_animation_frame();
        }
        // The real width; a change draws the section again next frame.
        let width = self.width.clone();
        let measure = canvas(
            move |bounds, window, _| {
                let measured = f32::from(bounds.size.width);
                if (measured - width.get()).abs() > 0.5 {
                    width.set(measured);
                    window.request_animation_frame();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        let body = self
            .rows
            .list(cx.processor(|this, row, _, cx| this.render_row(row, cx)))
            .scrollbar()
            .flex_1()
            .min_h_0();
        let picture = self.follow_picture(window, cx);
        let body = match self.has_pane() {
            true => div()
                .flex()
                .flex_1()
                .min_h_0()
                .gap(px(logic::PANE_GAP))
                .child(body.min_w_0())
                .child(self.render_pane(picture, cx))
                .into_any_element(),
            false => body.into_any_element(),
        };
        v_flex()
            .key_context(CONTEXT)
            .on_action(cx.listener(|this, _: &SelectLeft, _, cx| this.step(Step::Left, cx)))
            .on_action(cx.listener(|this, _: &SelectRight, _, cx| this.step(Step::Right, cx)))
            .on_action(cx.listener(|this, _: &SelectUp, _, cx| this.step(Step::Up, cx)))
            .on_action(cx.listener(|this, _: &SelectDown, _, cx| this.step(Step::Down, cx)))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let keystroke = &event.keystroke;
                let file_use = match keystroke.modifiers {
                    modifiers if !modifiers.modified() => FileUse::Open,
                    modifiers if modifiers == Modifiers::secondary_key(cx) => FileUse::Reveal,
                    _ => return,
                };
                if keystroke.key != "enter" {
                    return;
                }
                // On a chip or on "Try again" Enter presses that.
                if !this.search.focus_handle(cx).is_focused(window) {
                    return;
                }
                // Unhandled, macOS may hand a held Enter to the field as text.
                cx.stop_propagation();
                if this.enter_pressed(event.is_held, cx)
                    && let Some(tile) = this.tiles.get(this.selected).cloned()
                {
                    this.open(tile, file_use, window, cx)
                }
            }))
            .on_key_up(cx.listener(|this, event: &KeyUpEvent, _, _| {
                if event.keystroke.key == "enter" {
                    this.enter_down_at = None;
                }
            }))
            .on_action(cx.listener(|this, _: &Dismiss, window, cx| this.dismiss(window, cx)))
            // A press anywhere in the section leaves the keyboard with the field; without this
            // the surface around the section, focusable too, takes it.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.focus_field(window, cx);
                    window.prevent_default();
                }),
            )
            .relative()
            .size_full()
            .gap(px(tokens::GAP))
            .child(measure)
            .child(
                div().flex_none().h(px(logic::SEARCH_HEIGHT)).child(
                    Input::new(&self.search)
                        .cleanable(true)
                        .when_some(self.render_mic(mic, cx), Input::suffix),
                ),
            )
            .children(self.render_phrase_line(mic, cx))
            .child(self.render_chips(&chip_widths, cx))
            .children(understood)
            .children(strip)
            .children(self.render_refused(cx))
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::path::Path;

    use gpui::{
        Bounds, Global, InputEvent as _, Keystroke, MouseDownEvent, MouseUpEvent, Pixels, Point,
        TestAppContext, VisualTestContext, point, size,
    };
    use gpui_component::Root;
    use serde_json::json;
    use toolcrab_core::{Command, Settings};
    use toolcrab_ui::feature::{Done, FeatureUi, Run, Toggle};
    use toolcrab_ui::host::Host;
    use toolcrab_ui::phrase::{Hearing, Offer};
    use toolcrab_ui::testing::{FakePhrases, TestSettings, quiet_host};

    use crate::service::files::service::{Files, RealDisk};
    use crate::service::launcher::FRESH;
    use crate::service::launcher::tests::{ByHand, FakeSystem};
    use logic::OPEN_GUARD;

    mod card;
    mod files;
    mod kept;
    mod refused;
    mod scenarios;
    mod searched;

    /// The language of the filter chips and the card that offers folders in one test.
    pub(super) struct ShownLocale(pub &'static str);

    impl Global for ShownLocale {}

    #[derive(Default)]
    struct PanelsClosed(usize);

    impl Global for PanelsClosed {}

    /// The one feature with actions: those it offers, and what was asked of it.
    #[derive(Default)]
    struct Fake {
        offered: Vec<Action>,
        off: bool,
        refuses: bool,
        ran: Vec<String>,
    }

    impl Global for Fake {}

    struct FakeUi;

    /// How long `fake.late` waits before it runs.
    const LATE: Duration = Duration::from_millis(200);

    impl FeatureUi for FakeUi {
        fn id(&self) -> &'static str {
            "fake"
        }

        fn actions(&self, cx: &App) -> Vec<Action> {
            cx.global::<Fake>().offered.clone()
        }

        fn observe_quick(&self, on_change: OnChange, cx: &mut App) -> Option<Subscription> {
            Some(cx.observe_global::<Fake>(move |cx| on_change(cx)))
        }

        fn run_action(&self, command: Command, from: Presentation, done: Done, cx: &mut App) {
            let late = command.name == "fake.late";
            cx.spawn(async move |cx| {
                if late {
                    cx.background_executor().timer(LATE).await;
                }
                cx.update(|cx| {
                    let succeeded = host::dispatch_from(from, command, cx);
                    done(succeeded, cx);
                });
            })
            .detach();
        }
    }

    /// Flips the toggle that ran, as a feature does.
    fn fake_dispatch(command: Command, cx: &mut App) -> bool {
        let fake = cx.global_mut::<Fake>();
        fake.ran.push(command.name.clone());
        if !fake.refuses {
            for action in &mut fake.offered {
                if action.id == command.name {
                    let on = action.toggle.as_ref().map(|toggle| !toggle.on);
                    action.toggle = toggle(on);
                }
            }
        }
        !fake.refuses
    }

    fn toggle(on: Option<bool>) -> Option<Toggle> {
        on.map(|on| Toggle {
            on,
            word: if on { "On" } else { "Off" }.into(),
        })
    }

    fn action(id: &'static str, title: &'static str, on: Option<bool>) -> Action {
        Action {
            id: id.into(),
            title: title.into(),
            icon: Lucide::Play,
            toggle: toggle(on),
            run: Run::Command(Command::new(id, json!({}))),
        }
    }

    /// The section as a surface shows it: in a window's `Root`, under an element that takes the
    /// focus of a press nobody else took.
    struct Surface {
        focus: FocusHandle,
        section: Entity<LauncherSection>,
        /// False while it shows another section.
        shown: bool,
        /// The clicks that nothing in the section kept to itself.
        clicks: usize,
        /// Whether something else that can be dragged lies over the window's lower right corner.
        has_other_drag: bool,
        /// Another number shows the section elsewhere, which is an opening for it.
        place: usize,
    }

    impl Render for Surface {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .id(("surface", self.place))
                .size_full()
                .track_focus(&self.focus)
                .on_click(cx.listener(|this, _, _, _| this.clicks += 1))
                .children(self.shown.then(|| self.section.clone()))
                .when(self.has_other_drag, |this| {
                    let other = div()
                        .id("other-drag")
                        .debug_selector(|| "other-drag".into());
                    let other = other.absolute().bottom_0().right_0().size(px(30.0));
                    this.child(other.on_drag((), |_, _, _, cx| cx.new(|_| gpui::Empty)))
                })
        }
    }

    struct Rig {
        system: FakeSystem,
        service: ByHand,
        model: Entity<LauncherModel>,
        view: Entity<LauncherSection>,
        surface: Entity<Surface>,
        /// How often the section asked to close.
        closed: Rc<Cell<usize>>,
        window: VisualTestContext,
    }

    impl Rig {
        /// The section in a window of 308 × 400 points, so three tiles wide, before the first
        /// scan ended.
        fn open(
            name: &str,
            system: FakeSystem,
            presentation: Presentation,
            cx: &mut TestAppContext,
        ) -> Self {
            let files = Arc::new(Files::new(Box::new(RealDisk)));
            Self::open_with(name, system, files, Settings::default(), presentation, cx)
        }

        /// [`Self::open`] with the file search over `files`; it answers once it is started.
        fn open_with(
            name: &str,
            system: FakeSystem,
            files: Arc<Files>,
            settings: Settings,
            presentation: Presentation,
            cx: &mut TestAppContext,
        ) -> Self {
            let service = ByHand::start(name, system.clone());
            let search = Arc::new(FileSearch::new(service.launcher.clone(), files.clone()));
            let model = cx.update(|cx| {
                gpui_component::init(cx);
                init(cx);
                cx.set_global(PanelsClosed::default());
                cx.set_global(Fake::default());
                cx.set_global(UiRegistry(vec![Rc::new(FakeUi)]));
                cx.set_global(Host {
                    leaves_panels: |name| name == crate::OPEN,
                    close_panels: |cx| cx.global_mut::<PanelsClosed>().0 += 1,
                    dispatch: fake_dispatch,
                    is_running: |cx, _| !cx.global::<Fake>().off,
                    show_tool: |id, cx| cx.global_mut::<Fake>().ran.push(id.into()),
                    expected_width: |_, _| 308.0,
                    ..quiet_host()
                });
                cx.set_global(TestSettings(settings));
                LauncherModel::with_files(service.launcher.clone(), files, search, cx)
            });
            let shown = model.clone();
            let mut shown_in = None;
            let closed = Rc::new(Cell::new(0));
            let count = closed.clone();
            let close: CloseSection = Rc::new(move |_, _| count.set(count.get() + 1));
            let handle = cx.open_window(size(px(308.0), px(400.0)), |window, cx| {
                let section =
                    cx.new(|cx| LauncherSection::new(shown, close, presentation, window, cx));
                let surface = cx.new(|cx| Surface {
                    focus: cx.focus_handle(),
                    section,
                    shown: true,
                    clicks: 0,
                    has_other_drag: false,
                    place: 0,
                });
                shown_in = Some(surface.clone());
                Root::new(surface, window, cx)
            });
            let surface = shown_in.unwrap();
            let view = cx.read(|cx| surface.read(cx).section.clone());
            let mut window = VisualTestContext::from_window(handle.into(), cx);
            window.update(|window, cx| {
                window.activate_window();
                let search = view.read(cx).search.clone();
                search.update(cx, |search, cx| search.focus(window, cx));
            });
            window.run_until_parked();
            Self {
                system,
                service,
                model,
                view,
                surface,
                closed,
                window,
            }
        }

        /// Shows another section of the same surface, then this one again.
        fn reopen(&mut self) {
            for shown in [false, true] {
                self.surface.update(&mut self.window, |surface, cx| {
                    surface.shown = shown;
                    cx.notify();
                });
                self.window.run_until_parked();
            }
            self.window.update(|window, cx| {
                self.view
                    .update(cx, |view, cx| view.focus_field(window, cx))
            });
            self.work();
        }

        /// The section some time after the first scan ended, so no tile is held.
        fn ready(name: &str, presentation: Presentation, cx: &mut TestAppContext) -> Self {
            let mut rig = Self::open(name, FakeSystem::new(&APPS), presentation, cx);
            rig.work();
            rig.advance(OPEN_GUARD);
            rig
        }

        /// Lets the service do what was asked and the section hear of it.
        fn work(&mut self) {
            self.service.work();
            self.window.run_until_parked();
        }

        fn click(&mut self, x: f32, y: f32) {
            self.click_number(1, x, y);
        }

        /// The click `click_count` of a series, as the system counts them (from 1).
        fn click_number(&mut self, click_count: usize, x: f32, y: f32) {
            self.press_and_release(click_count, click_count, x, y);
        }

        /// A click whose press and release the system counts apart.
        fn press_and_release(&mut self, down_count: usize, up_count: usize, x: f32, y: f32) {
            let position = point(px(x), px(y));
            self.window.simulate_event(MouseDownEvent {
                position,
                button: MouseButton::Left,
                click_count: down_count,
                ..Default::default()
            });
            self.window.simulate_event(MouseUpEvent {
                position,
                button: MouseButton::Left,
                click_count: up_count,
                ..Default::default()
            });
            self.work();
        }

        fn advance(&mut self, time: Duration) {
            self.window.executor().advance_clock(time);
        }

        /// Presses and releases each of `keys`.
        fn keys(&mut self, keys: &str) {
            for key in keys.split(' ') {
                self.window.simulate_keystrokes(key);
                self.release(key);
            }
            self.work();
        }

        fn release(&mut self, key: &str) {
            let keystroke = Keystroke {
                key: key.to_string(),
                ..Default::default()
            };
            self.window.simulate_event(KeyUpEvent { keystroke });
        }

        /// One key-down of Enter, without its release.
        fn enter_down(&mut self, is_held: bool) {
            self.window.simulate_event(KeyDownEvent {
                keystroke: Keystroke::parse("enter").unwrap().with_simulated_ime(),
                is_held,
                prefer_character_input: false,
            });
            self.work();
        }

        /// Changes the fake feature, which tells of it.
        fn fake(&mut self, change: impl FnOnce(&mut Fake)) {
            self.window
                .update(|_, cx| cx.update_global(|fake: &mut Fake, _| change(fake)));
            self.work();
        }

        fn ran(&mut self) -> Vec<String> {
            self.window.read(|cx| cx.global::<Fake>().ran.clone())
        }

        fn failed(&mut self) -> Option<Failure> {
            self.window.read(|cx| self.model.read(cx).failed.clone())
        }

        fn used(&self, key: &str) -> u32 {
            let usage = &self.service.launcher.snapshot().usage;
            usage.get(key).map_or(0, |used| used.count)
        }

        /// The state word of the tile at `index`.
        fn word(&mut self, index: usize) -> Option<String> {
            self.window.read(|cx| {
                let tile = &self.view.read(cx).tiles[index];
                tile.state_word().map(str::to_string)
            })
        }

        fn line(&mut self) -> Option<StateLine> {
            self.window.read(|cx| {
                let mut rows = self.view.read(cx).rows.keys().iter();
                rows.find_map(|row| match row {
                    Row::State(line) => Some(*line),
                    _ => None,
                })
            })
        }

        fn filter(&mut self) -> Filter {
            self.window.read(|cx| self.view.read(cx).filter)
        }

        fn chip(&mut self, filter: Filter) -> Bounds<Pixels> {
            let id: &'static str = format!("launcher-filter-{filter:?}").leak();
            self.window.debug_bounds(id).expect("drawn")
        }

        fn click_chip(&mut self, filter: Filter) {
            let center = self.chip(filter).center();
            self.click(center.x.into(), center.y.into());
        }

        fn launched(&self) -> Vec<String> {
            self.system.get(|world| world.launched.clone())
        }

        fn panels_closed(&mut self) -> usize {
            self.window.read(|cx| cx.global::<PanelsClosed>().0)
        }

        fn field_focused(&mut self) -> bool {
            self.window.update(|window, cx| {
                let field = self.view.read(cx).search.focus_handle(cx);
                field.is_focused(window)
            })
        }

        /// The typed text, the selected tile and the tiles' keys.
        fn state(&mut self) -> (String, usize, Vec<String>) {
            self.window.read(|cx| {
                let view = self.view.read(cx);
                let typed = view.search.read(cx).value().to_string();
                assert_eq!(typed, view.query, "the tiles are those of the field");
                let keys = view.tiles.iter().map(|tile| tile.key.clone()).collect();
                (typed, view.selected, keys)
            })
        }
    }

    /// Where the list begins, under the field and the one row the English chips take.
    const LIST_TOP: f32 = logic::SEARCH_HEIGHT + logic::CHIP_HEIGHT + 2.0 * tokens::GAP;

    const APPS: [(&str, &str); 4] = [
        ("com.siri.one", "Siri"),
        ("com.siri.two", "Siri"),
        ("org.a.mail", "Mail"),
        ("z", "Zed"),
    ];
    const ALL: [&str; 4] = ["org.a.mail", "com.siri.one", "com.siri.two", "z"];

    #[gpui::test]
    fn typing_and_enter_open_the_selected_app_close_the_panel_and_clear_the_field(
        cx: &mut TestAppContext,
    ) {
        let mut rig = Rig::ready("launcher-ui-enter", Presentation::Popover, cx);
        rig.keys("right right");
        let (typed, selected, keys) = rig.state();
        assert_eq!((typed.as_str(), selected), ("", 2));
        assert_eq!(keys, ALL);
        rig.window.simulate_input("siri");
        let (typed, selected, keys) = rig.state();
        assert_eq!((typed.as_str(), selected), ("siri", 0), "typing resets");
        assert_eq!(keys, ["com.siri.one", "com.siri.two"]);
        rig.keys("right enter");
        assert_eq!(rig.launched(), ["com.siri.two"], "by key, not by name");
        assert_eq!(rig.panels_closed(), 1);
        assert_eq!(rig.state(), ("".into(), 0, ALL.map(String::from).to_vec()));
        rig.reopen();
        let keys = rig.state().2;
        assert_eq!(keys[0], "com.siri.two", "the most used one");
        assert_eq!(keys[1..], ALL);
    }

    #[gpui::test]
    fn a_click_opens_the_tile_and_the_main_window_stays(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-click", Presentation::Window, cx);
        // Under the field and the heading, the second of three columns.
        let y = LIST_TOP + logic::HEADING_HEIGHT + logic::TILE_HEIGHT / 2.0;
        rig.click(154.0, y);
        assert_eq!(rig.launched(), ["com.siri.one"]);
        assert_eq!(rig.panels_closed(), 0);
    }

    /// The middle of the first row of tiles in column `column` (from 0) of three, under
    /// `headings` headings.
    fn first_row(column: usize, headings: usize) -> (f32, f32) {
        let top = LIST_TOP + headings as f32 * logic::HEADING_HEIGHT;
        (50.0 + 104.0 * column as f32, top + logic::TILE_HEIGHT / 2.0)
    }

    #[gpui::test]
    fn the_field_keeps_the_keyboard_after_any_click_in_the_section(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-focus", Presentation::Window, cx);
        rig.fake(|fake| fake.offered = vec![action("fake.awake", "Mail awake", Some(false))]);
        rig.window.simulate_input("mail");
        let (app, toggle) = (first_row(0, 0), first_row(1, 0));
        rig.click(toggle.0, toggle.1);
        assert_eq!(rig.ran(), ["fake.awake"]);
        assert!(rig.field_focused(), "a toggle");
        rig.click_number(2, toggle.0, toggle.1);
        assert!(rig.field_focused(), "a click that does nothing");
        rig.click(300.0, 390.0);
        assert!(rig.field_focused(), "an empty place");
        rig.window.simulate_input("l");
        assert_eq!(rig.state().0, "maill", "typed after the clicks");
        rig.keys("backspace");
        rig.advance(OPEN_GUARD);
        rig.click(app.0, app.1);
        assert_eq!(rig.launched(), ["org.a.mail"]);
        assert!(rig.field_focused(), "an app");
        rig.window.simulate_input("zed");
        assert_eq!(rig.state().0, "zed");
        // The focus left the section, as when the island opened by the pointer.
        rig.window.update(|window, cx| window.blur(cx));
        assert!(!rig.field_focused());
        rig.click(toggle.0, toggle.1);
        assert!(rig.field_focused());
    }

    #[gpui::test]
    fn a_double_click_opens_only_the_app_it_began_on(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-double", Presentation::Window, cx);
        rig.keys("enter");
        assert_eq!(rig.launched(), ["org.a.mail"]);
        rig.advance(OPEN_GUARD);
        rig.window.simulate_input("zed");
        let (x, y) = first_row(0, 0);
        rig.click(x, y);
        assert_eq!(rig.state().2[0], "org.a.mail", "another app is there now");
        rig.click(x, y);
        rig.keys("enter");
        rig.advance(OPEN_GUARD - Duration::from_millis(1));
        rig.click(x, y);
        assert_eq!(rig.launched(), ["org.a.mail", "z"]);
        rig.advance(Duration::from_millis(1));
        rig.click(x, y);
        assert_eq!(rig.launched(), ["org.a.mail", "z", "org.a.mail"]);
    }

    #[gpui::test]
    fn the_later_clicks_of_a_slow_double_click_open_nothing(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-slow-double", Presentation::Window, cx);
        rig.keys("enter");
        rig.advance(OPEN_GUARD);
        rig.window.simulate_input("zed");
        let (x, y) = first_row(0, 0);
        rig.click_number(1, x, y);
        assert_eq!(rig.state().2[0], "org.a.mail", "another app is there now");
        for later in [2, 3] {
            rig.advance(OPEN_GUARD);
            rig.click_number(later, x, y);
            assert_eq!(rig.launched(), ["org.a.mail", "z"], "click {later}");
        }
        rig.click_number(1, x, y);
        assert_eq!(rig.launched(), ["org.a.mail", "z", "org.a.mail"]);
    }

    #[gpui::test]
    fn a_slow_press_opens_the_tile(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-slow-press", Presentation::Window, cx);
        let (x, y) = first_row(1, 1);
        rig.press_and_release(1, 0, x, y);
        assert_eq!(rig.launched(), ["com.siri.one"]);
    }

    #[gpui::test]
    fn a_held_enter_opens_one_app(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-held-enter", Presentation::Window, cx);
        rig.enter_down(false);
        assert_eq!(rig.launched(), ["org.a.mail"]);
        for _ in 0..2 {
            rig.advance(OPEN_GUARD);
            rig.enter_down(true);
            assert_eq!(rig.launched(), ["org.a.mail"]);
        }
        rig.release("enter");
        rig.enter_down(false);
        assert_eq!(rig.launched().len(), 2, "a new press");
    }

    #[gpui::test]
    fn a_held_enter_the_system_does_not_mark_opens_one_app(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-unmarked-enter", Presentation::Window, cx);
        rig.enter_down(false);
        rig.advance(Duration::from_millis(660));
        for _ in 0..100 {
            rig.enter_down(false);
            assert_eq!(rig.launched(), ["org.a.mail"]);
            rig.advance(Duration::from_millis(30));
        }
        rig.release("enter");
        rig.enter_down(false);
        assert_eq!(rig.launched().len(), 2, "a new press");
        rig.release("enter");
        rig.advance(OPEN_GUARD - Duration::from_millis(1));
        rig.enter_down(false);
        assert_eq!(rig.launched().len(), 2, "still guarded");
        rig.release("enter");
        rig.advance(Duration::from_millis(1));
        rig.enter_down(false);
        assert_eq!(rig.launched().len(), 3, "the guard is over");
    }

    #[gpui::test]
    fn an_enter_whose_release_was_missed_opens_again_after_the_repeat_gap(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-missed-release", Presentation::Window, cx);
        rig.enter_down(false);
        rig.advance(REPEAT_GAP - Duration::from_millis(1));
        rig.enter_down(false);
        assert_eq!(rig.launched().len(), 1, "999 ms: a repeat");
        rig.advance(REPEAT_GAP);
        rig.enter_down(false);
        assert_eq!(rig.launched().len(), 2, "1000 ms: a new press");
    }

    #[gpui::test]
    fn a_click_on_a_frame_older_than_the_list_opens_the_app_it_shows(cx: &mut TestAppContext) {
        let shifted = [&[("a", "Alpha")], &APPS[..]].concat();
        let gone = [APPS[1], APPS[2], APPS[3]].to_vec();
        for (name, apps, expected) in [
            ("launcher-ui-shifted", shifted, &["com.siri.one"][..]),
            ("launcher-ui-gone", gone, &[]),
        ] {
            let mut rig = Rig::ready(name, Presentation::Window, cx);
            rig.keys("right right");
            rig.system.set(|world| {
                world.apps = Some(apps);
                world.clock += FRESH.as_secs() + 1;
            });
            rig.service.launcher.refresh();
            rig.service.work();
            let (x, y) = first_row(1, 1);
            let position: Point<Pixels> = point(px(x), px(y));
            let view = rig.view.clone();
            // In one update, so no frame is drawn between the new list and the click.
            rig.window.update(|window, cx| {
                view.update(cx, |view, cx| {
                    view.follow_list(cx);
                    // Its hold would hide which tile the click is for.
                    view.guard.release_replaced();
                });
                assert_ne!(view.read(cx).tiles[1].key, "com.siri.one");
                let down = MouseDownEvent {
                    position,
                    button: MouseButton::Left,
                    click_count: 1,
                    ..Default::default()
                };
                let up = MouseUpEvent {
                    position,
                    button: MouseButton::Left,
                    click_count: 1,
                    ..Default::default()
                };
                window.dispatch_event(down.to_platform_input(), cx);
                window.dispatch_event(up.to_platform_input(), cx);
                let now = cx.background_executor().now();
                assert!(view.read(cx).guard.holds("any", now), "the click arrived");
            });
            rig.work();
            assert_eq!(rig.launched(), expected, "{name}");
        }
    }

    #[gpui::test]
    fn a_tile_alone_in_its_row_is_as_wide_as_one_in_a_full_row(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-tile-width", Presentation::Window, cx);
        let mut bounds = |id| rig.window.debug_bounds(id).expect("drawn");
        let full = bounds("launcher-All-org.a.mail");
        let alone = bounds("launcher-All-z");
        assert!(alone.origin.y > full.origin.y, "a row of its own");
        assert_eq!(alone.origin.x, full.origin.x);
        let differ = f32::from(alone.size.width) - f32::from(full.size.width);
        assert!(differ.abs() < 0.5, "{alone:?} {full:?}");
    }

    #[gpui::test]
    fn the_clear_button_and_escape_empty_the_field(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-clear", Presentation::Window, cx);
        rig.window.simulate_input("zed");
        assert_eq!(rig.state(), ("zed".into(), 0, vec!["z".into()]));
        rig.click(292.0, logic::SEARCH_HEIGHT / 2.0);
        assert_eq!(rig.state().0, "", "the button");
        assert_eq!(rig.state().2, ALL);
        rig.window.simulate_input("qqqq");
        rig.keys("down enter");
        assert_eq!(rig.state(), ("qqqq".into(), 0, vec![]));
        assert!(rig.launched().is_empty(), "nothing is selected");
        rig.keys("escape");
        assert_eq!(rig.state().0, "", "Escape");
        assert_eq!(rig.state().2, ALL);
    }

    #[gpui::test]
    fn a_long_list_asks_only_for_the_icons_near_the_view(cx: &mut TestAppContext) {
        let apps: Vec<(&str, &str)> = (0..400)
            .map(|n| (&*format!("none.{n}").leak(), &*format!("App {n:03}").leak()))
            .collect();
        let system = FakeSystem::new(&apps);
        let mut rig = Rig::open("launcher-ui-icons", system, Presentation::Popover, cx);
        rig.work();
        let model = rig.model.clone();
        let asked = |rig: &mut Rig| rig.window.read(|cx| model.read(cx).icons.len());
        // At most (400 + 200) / 100 rows and one cut at the edge.
        let first = asked(&mut rig);
        assert!((9..=21).contains(&first), "{first}");
        rig.keys("down down down down down down down down down down down down");
        let scrolled = asked(&mut rig);
        assert!(scrolled > first && scrolled <= 63, "{scrolled}");
    }

    #[gpui::test]
    fn an_app_that_did_not_open_is_kept_until_one_opens(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-failed", Presentation::Popover, cx);
        rig.system.set(|world| world.refusal = Some("damaged"));
        for number in [1, 2] {
            rig.keys("enter");
            let failure = Failure {
                ran: Ran::App,
                title: "Mail".into(),
                number,
            };
            assert_eq!(rig.failed(), Some(failure));
            rig.advance(OPEN_GUARD);
        }
        rig.system.set(|world| world.refusal = None);
        rig.keys("enter");
        assert_eq!(rig.failed(), None);
    }

    #[gpui::test]
    fn the_tiles_come_with_the_first_scan_or_with_try_again(cx: &mut TestAppContext) {
        let system = FakeSystem::default();
        let mut rig = Rig::open("launcher-ui-retry", system, Presentation::Popover, cx);
        assert_eq!(rig.line(), Some(StateLine::Looking));
        rig.work();
        assert_eq!(rig.line(), Some(StateLine::Failed));
        assert_eq!(rig.system.get(|world| world.scans), 1, "no scan by itself");
        rig.system.set(|world| world.apps = Some(APPS.to_vec()));
        // The button is the lower half of the state line.
        let y = LIST_TOP + 0.7 * tokens::EMPTY_STATE_HEIGHT;
        rig.click(154.0, y);
        assert_eq!(rig.line(), None);
        assert_eq!(rig.state().2, ALL);
    }

    #[gpui::test]
    fn a_wider_window_gets_more_columns(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-width", Presentation::Window, cx);
        let view = rig.view.clone();
        let rows = |rig: &mut Rig| rig.window.read(|cx| view.read(cx).rows.len());
        assert_eq!(rows(&mut rig), 3, "a heading and two rows of three");
        rig.window.simulate_resize(size(px(548.0), px(400.0)));
        rig.window.run_until_parked();
        rig.window.update(|window, _| window.refresh());
        rig.window.run_until_parked();
        assert_eq!(rows(&mut rig), 2);
    }

    #[gpui::test]
    fn an_action_runs_closes_the_panel_and_is_counted_but_never_launched(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-action", Presentation::Popover, cx);
        rig.fake(|fake| {
            fake.offered = vec![
                action("fake.go", "Pick a colour", None),
                Action {
                    run: Run::ShowTool("timer"),
                    ..action("section.timer", "Timer", None)
                },
            ];
        });
        assert_eq!(rig.state().2, ALL, "an unused action is found by typing");
        rig.window.simulate_input("pick");
        assert_eq!(rig.state().2, ["action:fake.go"]);
        rig.keys("enter");
        assert_eq!(rig.ran(), ["fake.go"]);
        assert_eq!(rig.panels_closed(), 1);
        assert_eq!(rig.used("action:fake.go"), 1);
        assert_eq!(rig.state().0, "");
        rig.reopen();
        let keys = rig.state().2;
        assert_eq!(keys[0], "action:fake.go", "the most used one");
        assert_eq!(keys[1..], ALL, "all apps holds none");
        rig.advance(OPEN_GUARD);
        rig.window.simulate_input("timer");
        let (x, y) = first_row(0, 0);
        rig.click(x, y);
        assert_eq!(rig.ran(), ["fake.go", "timer"], "its section");
        assert_eq!(
            (rig.panels_closed(), rig.used("action:section.timer")),
            (2, 1)
        );
        assert!(rig.launched().is_empty());
        let icons = rig.window.read(|cx| rig.model.read(cx).icons.len());
        assert_eq!(icons, 4, "no app is asked for an action's icon");
    }

    #[gpui::test]
    fn an_app_and_an_action_of_one_title_each_open_their_own(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-same-title", Presentation::Window, cx);
        rig.fake(|fake| fake.offered = vec![action("fake.mail", "Mail", None)]);
        rig.window.simulate_input("mail");
        assert_eq!(rig.state().2, ["action:fake.mail", "org.a.mail"]);
        let (x, y) = first_row(1, 0);
        rig.click(x, y);
        assert_eq!((rig.launched().len(), rig.ran().len()), (1, 0));
        rig.advance(OPEN_GUARD);
        rig.window.simulate_input("mail");
        assert_eq!(
            rig.state().2,
            ["org.a.mail", "action:fake.mail"],
            "by usage"
        );
        rig.click(x, y);
        assert_eq!((rig.launched().len(), rig.ran().len()), (1, 1));
        assert_eq!(
            (rig.used("org.a.mail"), rig.used("action:fake.mail")),
            (1, 1)
        );
    }

    #[gpui::test]
    fn a_toggle_keeps_the_panel_and_the_text_and_shows_its_new_state(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-toggle", Presentation::Popover, cx);
        rig.fake(|fake| fake.offered = vec![action("fake.awake", "Keep awake", Some(false))]);
        rig.window.simulate_input("awake");
        assert_eq!(rig.word(0).as_deref(), Some("Off"));
        rig.keys("enter");
        assert_eq!(rig.word(0).as_deref(), Some("On"));
        assert_eq!((rig.state().0.as_str(), rig.panels_closed()), ("awake", 0));
        assert_eq!(rig.used("action:fake.awake"), 1);
        rig.fake(|fake| fake.offered[0].toggle = toggle(Some(false)));
        assert_eq!(rig.word(0).as_deref(), Some("Off"), "changed elsewhere");
    }

    #[gpui::test]
    fn a_long_title_and_a_long_state_word_stay_in_their_lines_inside_the_tile(
        cx: &mut TestAppContext,
    ) {
        let mut rig = Rig::ready("launcher-ui-long-title", Presentation::Popover, cx);
        let long = "Start a timer that rings after five whole minutes from now";
        let cases = [
            (long, None, 2.0),
            (long, Some("Off"), 1.0),
            (long, Some("Nicht stumm geschaltet oder so"), 1.0),
            (long, Some("Nichtstummgeschaltetodersoähnlich"), 1.0),
            ("Start", Some("Nicht stumm geschaltet oder so"), 1.0),
        ];
        // Three columns: of the narrowest tiles there are, then of the popover's.
        let narrowest = 3.0 * logic::TILE_MIN_WIDTH + 2.0 * logic::TILE_GAP;
        let runs = [narrowest, 308.0]
            .into_iter()
            .flat_map(|width| cases.map(|case| (width, case)));
        for (width, (title, word, title_lines)) in runs {
            rig.window.simulate_resize(size(px(width), px(400.0)));
            rig.fake(|fake| {
                let on = word.map(|_| false);
                let mut action = action("fake.awake", title, on);
                if let (Some(toggle), Some(word)) = (&mut action.toggle, word) {
                    toggle.word = word.into();
                }
                fake.offered = vec![action];
            });
            if rig.state().0.is_empty() {
                rig.window.simulate_input("start");
            }
            let mut bounds = |part: &str| {
                let id = format!("launcher-Matches-action:fake.awake{part}");
                rig.window.debug_bounds(id.leak())
            };
            let tile = bounds("").expect("drawn");
            let title = bounds("-title").expect("drawn");
            let tile_width = (width - 2.0 * logic::TILE_GAP) / 3.0;
            assert!((f32::from(tile.size.width) - tile_width).abs() < 0.5);
            assert_eq!(
                title.size.height,
                px(title_lines * NAME_LINE),
                "{width}, {word:?}"
            );
            let state = bounds("-state");
            assert_eq!(state.is_some(), word.is_some());
            if let Some(state) = state {
                assert_eq!(
                    state.size.height,
                    px(NAME_LINE),
                    "{width}, {word:?}: one line"
                );
                assert!(
                    state.top() >= title.bottom(),
                    "{width}, {word:?}: under the title"
                );
            }
            let text = state.unwrap_or(title);
            assert!(
                text.bottom() <= tile.bottom(),
                "{width}, {word:?}: inside the tile"
            );
        }
    }

    #[gpui::test]
    fn what_ran_keeps_its_place_until_the_query_changes_or_the_section_opens(
        cx: &mut TestAppContext,
    ) {
        let mut rig = Rig::ready("launcher-ui-in-place", Presentation::Window, cx);
        rig.fake(|fake| {
            fake.offered = vec![
                action("fake.all", "Mute all", Some(false)),
                action("fake.mic", "Mute mic", Some(false)),
                action("fake.zoom", "Mute zoom", Some(false)),
            ];
        });
        let before = ["action:fake.all", "action:fake.mic", "action:fake.zoom"];
        let after = ["action:fake.zoom", "action:fake.all", "action:fake.mic"];
        rig.window.simulate_input("mute");
        assert_eq!(rig.state().2, before);
        let (x, y) = first_row(2, 0);
        for on in ["On", "Off"] {
            rig.click(x, y);
            assert_eq!(rig.state().2, before);
            assert_eq!(rig.word(2).as_deref(), Some(on));
            rig.advance(OPEN_GUARD);
        }
        assert_eq!(rig.used("action:fake.zoom"), 2);
        rig.fake(|fake| drop(fake.offered.remove(0)));
        assert_eq!(rig.state().2, before[1..], "one of them went");
        rig.fake(|fake| {
            fake.offered
                .insert(0, action("fake.all", "Mute all", Some(false)))
        });
        assert_eq!(rig.state().2, before, "and came back");
        rig.keys("backspace");
        assert_eq!(
            rig.state(),
            ("mut".into(), 0, after.map(String::from).to_vec())
        );
        rig.click(first_row(1, 0).0, y);
        rig.advance(OPEN_GUARD);
        rig.click(first_row(1, 0).0, y);
        rig.advance(OPEN_GUARD);
        rig.click(first_row(1, 0).0, y);
        assert_eq!(rig.used("action:fake.all"), 3);
        assert_eq!(rig.state().2, after);
        rig.reopen();
        assert_eq!(rig.state().0, "mut", "the text stays");
        assert_eq!(rig.state().2, [before[0], before[2], before[1]]);
    }

    #[gpui::test]
    fn the_most_used_keep_their_places_while_the_field_is_empty(cx: &mut TestAppContext) {
        let mut rig = Rig::open(
            "launcher-ui-most-used",
            FakeSystem::new(&APPS),
            Presentation::Window,
            cx,
        );
        rig.fake(|fake| {
            fake.offered = vec![
                action("fake.a", "Awake", Some(false)),
                action("fake.b", "Bright", Some(false)),
            ];
        });
        for id in ["fake.a", "fake.a", "fake.b"] {
            rig.service.launcher.count_action(id);
        }
        rig.work();
        rig.reopen();
        let most_used = ["action:fake.a", "action:fake.b"];
        assert_eq!(rig.state().2[..2], most_used);
        let (x, y) = first_row(1, 1);
        for _ in 0..3 {
            rig.click(x, y);
            rig.advance(OPEN_GUARD);
            assert_eq!(rig.state().2[..2], most_used);
        }
        // An app under the most used ones: it joins them at the next opening only.
        rig.click(
            x,
            y + logic::TILE_HEIGHT + logic::TILE_GAP + logic::HEADING_HEIGHT,
        );
        assert_eq!(rig.launched(), ["com.siri.one"]);
        assert_eq!(rig.state().2[..2], most_used);
        assert_eq!(rig.state().2[2..], ALL);
        rig.reopen();
        let keys = rig.state().2;
        assert_eq!(
            keys[..3],
            ["action:fake.b", "action:fake.a", "com.siri.one"]
        );
        assert_eq!(keys[3..], ALL);
    }

    #[gpui::test]
    fn a_double_click_and_a_held_enter_toggle_once(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-toggle-once", Presentation::Window, cx);
        rig.fake(|fake| fake.offered = vec![action("fake.awake", "Keep awake", Some(false))]);
        rig.window.simulate_input("awake");
        let (x, y) = first_row(0, 0);
        rig.click_number(1, x, y);
        rig.click_number(2, x, y);
        rig.click_number(1, x, y);
        assert_eq!(rig.ran().len(), 1, "guarded");
        assert_eq!(
            rig.used("action:fake.awake"),
            1,
            "a dropped click counts none"
        );
        rig.advance(OPEN_GUARD);
        rig.click_number(2, x, y);
        assert_eq!(rig.ran().len(), 1, "a slow double click");
        rig.enter_down(false);
        assert_eq!(rig.ran().len(), 2);
        for _ in 0..3 {
            rig.advance(OPEN_GUARD);
            rig.enter_down(true);
        }
        assert_eq!(rig.ran().len(), 2, "held");
        assert_eq!(rig.word(0).as_deref(), Some("Off"), "on and off again");
    }

    /// Three toggles found by "mute", in this order.
    fn three_toggles(rig: &mut Rig) {
        rig.fake(|fake| {
            fake.offered = vec![
                action("fake.a", "Mute a", Some(false)),
                action("fake.b", "Mute b", Some(false)),
                action("fake.c", "Mute c", Some(false)),
            ];
        });
        rig.window.simulate_input("mute");
    }

    #[gpui::test]
    fn after_a_toggle_only_that_toggle_is_guarded(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-two-toggles", Presentation::Window, cx);
        three_toggles(&mut rig);
        let click = |rig: &mut Rig, column| {
            let (x, y) = first_row(column, 0);
            rig.click(x, y);
        };
        click(&mut rig, 0);
        rig.advance(Duration::from_millis(400));
        click(&mut rig, 1);
        assert_eq!(rig.ran(), ["fake.a", "fake.b"], "400 ms apart");
        rig.advance(Duration::from_millis(199));
        click(&mut rig, 0);
        click(&mut rig, 1);
        assert_eq!(rig.ran().len(), 2, "599 and 199 ms after their own run");
        rig.advance(Duration::from_millis(1));
        click(&mut rig, 0);
        click(&mut rig, 1);
        assert_eq!(rig.ran(), ["fake.a", "fake.b", "fake.a"]);
    }

    #[gpui::test]
    fn after_an_app_every_tile_is_guarded(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-app-guard", Presentation::Window, cx);
        rig.keys("enter");
        assert_eq!(rig.launched().len(), 1);
        three_toggles(&mut rig);
        let (x, y) = first_row(1, 0);
        rig.click(x, y);
        rig.advance(OPEN_GUARD - Duration::from_millis(1));
        rig.click(x, y);
        rig.keys("enter");
        assert!(rig.ran().is_empty());
        rig.advance(Duration::from_millis(1));
        rig.click(x, y);
        assert_eq!(rig.ran(), ["fake.b"]);
    }

    #[gpui::test]
    fn the_neighbour_of_a_selected_tile_that_went_by_itself_runs_only_later(
        cx: &mut TestAppContext,
    ) {
        for (name, selected, left, neighbour) in [
            ("launcher-ui-gone-first", 0, 0, "fake.b"),
            ("launcher-ui-gone-middle", 1, 1, "fake.c"),
            ("launcher-ui-gone-last", 2, 1, "fake.b"),
        ] {
            let mut rig = Rig::ready(name, Presentation::Window, cx);
            three_toggles(&mut rig);
            for _ in 0..selected {
                rig.keys("right");
            }
            rig.fake(|fake| drop(fake.offered.remove(selected)));
            assert_eq!(rig.state().1, left);
            let (x, y) = first_row(left, 0);
            rig.keys("enter");
            rig.click(x, y);
            assert!(rig.ran().is_empty(), "{name}");
            rig.advance(OPEN_GUARD);
            rig.keys("enter");
            assert_eq!(rig.ran(), [neighbour], "{name}");
        }
        let mut rig = Rig::ready("launcher-ui-gone-other", Presentation::Window, cx);
        three_toggles(&mut rig);
        rig.fake(|fake| drop(fake.offered.remove(2)));
        rig.keys("enter");
        assert_eq!(rig.ran(), ["fake.a"], "the selected one is still there");
    }

    #[gpui::test]
    fn a_tile_that_lands_before_others_holds_them_all(cx: &mut TestAppContext) {
        let apps = [("music", "Music")];
        for (name, steps, expected) in [
            ("launcher-ui-lands-first", 0, "music"),
            ("launcher-ui-lands-chosen", 1, "action:fake.b"),
        ] {
            let system = FakeSystem::new(&apps);
            let mut rig = Rig::open(name, system, Presentation::Window, cx);
            rig.window.update(|_, cx| {
                cx.update_global(|fake: &mut Fake, _| {
                    fake.offered = vec![
                        action("fake.a", "Turn music off", Some(false)),
                        action("fake.b", "Turn music on", Some(false)),
                    ];
                })
            });
            rig.window.run_until_parked();
            rig.window.simulate_input("mu");
            for _ in 0..steps {
                rig.window.simulate_keystrokes("right");
            }
            assert!(rig.service.launcher.snapshot().loading);
            assert_eq!(rig.state().2, ["action:fake.a", "action:fake.b"]);
            rig.work();
            let (_, selected, keys) = rig.state();
            assert_eq!(keys, ["music", "action:fake.a", "action:fake.b"]);
            assert_eq!(keys[selected], expected, "{name}");
            rig.keys("enter");
            let (x, y) = first_row(0, 0);
            rig.click(x, y);
            assert!(rig.launched().is_empty() && rig.ran().is_empty(), "{name}");
            rig.advance(OPEN_GUARD);
            rig.keys("enter");
            let opened = [rig.launched(), rig.ran()].concat();
            assert_eq!(opened, [expected.trim_start_matches("action:")], "{name}");
        }
    }

    #[gpui::test]
    fn the_first_tiles_run_only_later_unless_the_user_changes_the_list(cx: &mut TestAppContext) {
        for (name, types) in [
            ("launcher-ui-first-waits", false),
            ("launcher-ui-first-typed", true),
        ] {
            let system = FakeSystem::new(&APPS);
            let mut rig = Rig::open(name, system, Presentation::Window, cx);
            assert!(rig.state().2.is_empty());
            rig.work();
            assert_eq!(rig.state().2, ALL);
            rig.keys("enter");
            assert!(rig.launched().is_empty(), "{name}");
            if types {
                rig.window.simulate_input("siri");
            } else {
                rig.advance(OPEN_GUARD);
            }
            rig.keys("enter");
            assert_eq!(rig.launched().len(), 1, "{name}");
        }
    }

    #[gpui::test]
    fn a_tile_that_lands_before_one_not_selected_leaves_the_selected_one_free(
        cx: &mut TestAppContext,
    ) {
        let mut rig = Rig::ready("launcher-ui-lands-between", Presentation::Window, cx);
        three_toggles(&mut rig);
        let (_, selected, before) = rig.state();
        rig.fake(|fake| {
            let new = action("fake.new", "Mute a and b", Some(false));
            fake.offered.insert(1, new);
        });
        let (_, still, keys) = rig.state();
        assert_eq!((keys.len(), still), (before.len() + 1, selected));
        assert_eq!(keys[0], before[0], "the selected one stayed");
        assert_eq!(keys[1], "action:fake.new");
        let (x, y) = first_row(1, 0);
        rig.click(x, y);
        assert!(rig.ran().is_empty(), "it landed under the pointer");
        rig.keys("enter");
        assert_eq!(rig.ran(), ["fake.a"], "it kept its place");
        rig.advance(OPEN_GUARD);
        rig.click(x, y);
        assert_eq!(rig.ran(), ["fake.a", "fake.new"]);
    }

    #[gpui::test]
    fn a_tile_that_took_the_place_of_another_or_came_last_runs_only_later(cx: &mut TestAppContext) {
        for (name, went, place) in [
            ("launcher-ui-took-place", Some(2), 2),
            ("launcher-ui-came-last", None, 3),
        ] {
            let mut rig = Rig::ready(name, Presentation::Window, cx);
            three_toggles(&mut rig);
            rig.fake(|fake| {
                went.map(|index| fake.offered.remove(index));
                fake.offered.push(action("fake.new", "Mute x", Some(false)));
            });
            assert_eq!(rig.state().2[place], "action:fake.new", "{name}");
            let (x, y) = first_row(place % 3, 0);
            let y = y + (place / 3) as f32 * (logic::TILE_HEIGHT + logic::TILE_GAP);
            rig.click(x, y);
            assert!(rig.ran().is_empty(), "{name}");
            let (other_x, other_y) = first_row(1, 0);
            rig.click(other_x, other_y);
            assert_eq!(rig.ran(), ["fake.b"], "{name}: it kept its place");
            rig.advance(OPEN_GUARD - Duration::from_millis(1));
            rig.click(x, y);
            assert_eq!(rig.ran().len(), 1, "{name}");
            rig.advance(Duration::from_millis(1));
            rig.click(x, y);
            assert_eq!(rig.ran(), ["fake.b", "fake.new"], "{name}");
        }
    }

    #[gpui::test]
    fn typing_frees_a_tile_that_came_by_itself(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-came-typed", Presentation::Window, cx);
        three_toggles(&mut rig);
        rig.fake(|fake| {
            let new = action("fake.new", "Mute x", Some(false));
            fake.offered.push(new);
        });
        rig.keys("right right right enter");
        assert!(rig.ran().is_empty(), "held");
        rig.window.simulate_input(" x");
        assert_eq!(rig.state().2, ["action:fake.new"]);
        rig.keys("enter");
        assert_eq!(rig.ran(), ["fake.new"]);
    }

    #[gpui::test]
    fn a_change_that_moves_nothing_keeps_the_hold_of_a_phrase(cx: &mut TestAppContext) {
        let (mut rig, fake) = with_phrases("launcher-ui-mic-then-came", cx);
        rig.click_mic();
        rig.hears(&fake, heard("Siri"));
        rig.fake(|fake| fake.offered = vec![action("fake.new", "Siri x", None)]);
        let keys = rig.state().2;
        assert_eq!(keys, ["com.siri.one", "com.siri.two", "action:fake.new"]);
        rig.keys("enter");
        assert!(rig.launched().is_empty() && rig.ran().is_empty());
        rig.advance(OPEN_GUARD);
        rig.keys("enter");
        assert_eq!(rig.launched(), ["com.siri.one"]);
    }

    #[gpui::test]
    fn a_new_text_or_filter_frees_the_tiles_after_the_selected_one_went(cx: &mut TestAppContext) {
        for (name, by_chip) in [
            ("launcher-ui-gone-typed", false),
            ("launcher-ui-gone-chip", true),
        ] {
            let mut rig = Rig::ready(name, Presentation::Window, cx);
            three_toggles(&mut rig);
            rig.fake(|fake| drop(fake.offered.remove(0)));
            rig.keys("enter");
            assert!(rig.ran().is_empty(), "{name}: held");
            if by_chip {
                rig.click_chip(Filter::Actions);
            } else {
                rig.window.simulate_input(" c");
            }
            let (_, selected, keys) = rig.state();
            rig.keys("enter");
            let ran = rig.ran();
            assert_eq!(ran.len(), 1, "{name}");
            assert_eq!(keys[selected], format!("action:{}", ran[0]), "{name}");
        }
    }

    #[gpui::test]
    fn a_new_text_or_filter_keeps_the_tiles_held_after_a_run(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-run-typed", Presentation::Window, cx);
        rig.keys("enter");
        assert_eq!(rig.launched().len(), 1);
        rig.window.simulate_input("siri");
        rig.keys("enter");
        rig.click_chip(Filter::Apps);
        rig.keys("enter");
        rig.advance(OPEN_GUARD - Duration::from_millis(1));
        rig.keys("enter");
        assert_eq!(rig.launched().len(), 1);
        rig.advance(Duration::from_millis(1));
        rig.keys("enter");
        assert_eq!(rig.launched().len(), 2);
    }

    #[gpui::test]
    fn a_failed_action_is_told_and_not_counted(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-action-failed", Presentation::Window, cx);
        rig.fake(|fake| {
            fake.offered = vec![action("fake.go", "Go", None)];
            fake.refuses = true;
        });
        rig.window.simulate_input("go");
        rig.keys("enter");
        let failure = Failure {
            ran: Ran::Action,
            title: "Go".into(),
            number: 1,
        };
        assert_eq!(rig.failed(), Some(failure));
        assert_eq!(rig.used("action:fake.go"), 0);
        rig.fake(|fake| fake.refuses = false);
        rig.advance(OPEN_GUARD);
        rig.window.simulate_input("go");
        rig.keys("enter");
        assert_eq!((rig.failed(), rig.used("action:fake.go")), (None, 1));
    }

    #[gpui::test]
    fn an_action_that_waits_for_the_panels_is_counted_when_it_ran(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-action-late", Presentation::Popover, cx);
        rig.fake(|fake| fake.offered = vec![action("fake.late", "Late", None)]);
        rig.window.simulate_input("late");
        rig.keys("enter");
        assert_eq!(rig.panels_closed(), 1);
        assert_eq!((rig.ran().len(), rig.used("action:fake.late")), (0, 0));
        rig.advance(LATE);
        rig.window.run_until_parked();
        rig.work();
        assert_eq!((rig.ran().len(), rig.used("action:fake.late")), (1, 1));
    }

    #[gpui::test]
    fn the_tiles_of_a_feature_turned_off_go_and_the_selection_stays_valid(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-feature-off", Presentation::Window, cx);
        rig.fake(|fake| {
            fake.offered = vec![
                action("fake.one", "Mail one", None),
                action("fake.two", "Mail two", None),
            ];
        });
        rig.window.simulate_input("mail");
        rig.keys("right right");
        assert_eq!(rig.state().1, 2);
        assert_eq!(rig.state().2[2], "action:fake.two");
        rig.fake(|fake| fake.off = true);
        assert_eq!(rig.state(), ("mail".into(), 0, vec!["org.a.mail".into()]));

        rig.fake(|fake| fake.off = false);
        rig.keys("escape");
        rig.window.simulate_input("two");
        assert_eq!(rig.state().2, ["action:fake.two"]);
        // As the app does after a module was turned off: a redraw, no signal of the feature.
        rig.window.update(|window, cx| {
            cx.update_global(|fake: &mut Fake, _| fake.off = true);
            window.refresh();
        });
        rig.work();
        assert_eq!(rig.state(), ("two".into(), 0, vec![]));
        rig.keys("enter");
        assert!(rig.ran().is_empty() && rig.launched().is_empty());
    }

    #[gpui::test]
    fn an_action_only_the_usage_knows_is_never_shown_nor_run(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-usage-only", Presentation::Window, cx);
        for id in ["fake.gone", "com.apple.Safari"] {
            rig.service.launcher.count_action(id);
        }
        rig.work();
        assert_eq!(rig.used("action:fake.gone"), 1);
        assert_eq!(rig.state().2, ALL);
        rig.window.simulate_input("gone");
        rig.keys("enter");
        assert!(rig.state().2.is_empty());
        assert!(rig.ran().is_empty() && rig.launched().is_empty());
    }

    #[gpui::test]
    fn the_media_buttons_and_the_mutes_are_never_listed_nor_found(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-left-out", Presentation::Window, cx);
        rig.fake(|fake| {
            fake.offered = vec![
                action("media.play_pause", "Play / pause", None),
                action("media.next", "Next track after a pause", None),
                action("audio.mute_all", "Mute the sound", Some(false)),
                action("audio.mic_mute", "Mute the microphone", Some(false)),
                action("fake.kept", "Mute or pause a track", None),
            ];
        });
        for id in [
            "media.play_pause",
            "media.next",
            "audio.mute_all",
            "audio.mic_mute",
            "fake.kept",
        ] {
            rig.service.launcher.count_action(id);
        }
        rig.work();
        rig.reopen();
        let kept = ["action:fake.kept"];
        let shown = rig.state().2;
        assert_eq!(shown[..1], kept, "the most used");
        assert_eq!(shown[1..], ALL);
        rig.click_chip(Filter::Actions);
        assert_eq!(rig.state().2, kept);
        for text in ["mute", "pause", "track"] {
            rig.window.simulate_input(text);
            for filter in [Filter::All, Filter::Actions] {
                rig.click_chip(filter);
                assert_eq!(rig.state().2, kept, "{text}, {filter:?}");
            }
            rig.keys("escape");
        }
    }

    #[gpui::test]
    fn actions_are_found_while_the_apps_are_listed_and_after_that_failed(cx: &mut TestAppContext) {
        let system = FakeSystem::default();
        let mut rig = Rig::open("launcher-ui-no-apps", system, Presentation::Window, cx);
        rig.window.update(|_, cx| {
            cx.update_global(|fake: &mut Fake, _| {
                fake.offered = vec![action("fake.awake", "Keep awake", Some(false))];
            })
        });
        rig.window.run_until_parked();
        rig.window.simulate_input("awake");
        assert!(rig.service.launcher.snapshot().loading);
        assert_eq!(rig.state().2, ["action:fake.awake"]);
        rig.keys("enter");
        assert!(!rig.service.launcher.snapshot().loading, "it failed");
        assert_eq!(rig.ran(), ["fake.awake"]);
        assert_eq!(rig.state().2, ["action:fake.awake"]);
        assert_eq!(rig.line(), Some(StateLine::Failed), "under it");
        rig.keys("escape");
        assert_eq!(rig.state().2, ["action:fake.awake"], "it was used");
        assert_eq!(rig.line(), Some(StateLine::Failed));
        rig.click_chip(Filter::Apps);
        assert_eq!(
            (rig.state().2.len(), rig.line()),
            (0, Some(StateLine::Failed))
        );
        rig.click_chip(Filter::Actions);
        assert_eq!((rig.state().2.len(), rig.line()), (1, None));
        rig.click_chip(Filter::All);
        rig.system.set(|world| world.apps = Some(APPS.to_vec()));
        // "Try again", under the heading and the row of the one action.
        let tiles = logic::HEADING_HEIGHT + logic::TILE_HEIGHT + logic::TILE_GAP;
        rig.click(154.0, LIST_TOP + tiles + 0.7 * tokens::EMPTY_STATE_HEIGHT);
        assert_eq!(rig.line(), None);
        assert_eq!(rig.state().2[1..], ALL);
    }

    /// The middle of row `row` (from 0) of the list in the launcher window, under `headings`
    /// headings.
    fn list_row(row: usize, headings: usize) -> (f32, f32) {
        let top = LIST_TOP + headings as f32 * logic::HEADING_HEIGHT;
        let step = logic::LINE_HEIGHT + logic::TILE_GAP;
        (154.0, top + row as f32 * step + logic::LINE_HEIGHT / 2.0)
    }

    #[gpui::test]
    fn in_the_launcher_window_each_tile_has_a_row_across_the_width(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-list", Presentation::Centre, cx);
        let mut top = LIST_TOP + logic::HEADING_HEIGHT;
        for key in ALL {
            let id: &'static str = format!("launcher-All-{key}").leak();
            let row = rig.window.debug_bounds(id).expect("drawn");
            assert_eq!(row.size, size(px(308.0), px(logic::LINE_HEIGHT)), "{key}");
            assert_eq!(row.origin, point(px(0.0), px(top)), "{key}");
            top += logic::LINE_HEIGHT + logic::TILE_GAP;
        }
        let height = rig.window.read(|cx| rig.view.read(cx).height());
        assert_eq!(height, top - logic::TILE_GAP, "neither cut nor spare");
        rig.window.simulate_resize(size(px(1200.0), px(400.0)));
        rig.window.run_until_parked();
        rig.window.update(|window, _| window.refresh());
        rig.window.run_until_parked();
        let rows = rig.window.read(|cx| rig.view.read(cx).rows.len());
        assert_eq!(rows, 1 + ALL.len(), "still one a row");
    }

    #[gpui::test]
    fn in_the_launcher_window_up_and_down_go_row_by_row_and_an_app_closes_it(
        cx: &mut TestAppContext,
    ) {
        let mut rig = Rig::ready("launcher-ui-list-keys", Presentation::Centre, cx);
        for (keys, selected) in [
            ("up", 0),
            ("down", 1),
            ("down down", 3),
            ("down", 3),
            ("up", 2),
        ] {
            rig.keys(keys);
            assert_eq!(rig.state().1, selected, "{keys}");
        }
        rig.keys("enter");
        assert_eq!(rig.launched(), ["com.siri.two"]);
        assert_eq!(rig.panels_closed(), 1);
        rig.advance(OPEN_GUARD);
        let (x, y) = list_row(3, 1);
        rig.click(x, y);
        assert_eq!(rig.launched(), ["com.siri.two", "z"], "the mouse");
        assert_eq!(rig.panels_closed(), 2);
    }

    #[gpui::test]
    fn in_the_launcher_window_a_toggle_stays_in_its_place_and_another_action_closes(
        cx: &mut TestAppContext,
    ) {
        let mut rig = Rig::ready("launcher-ui-list-toggle", Presentation::Centre, cx);
        three_actions(&mut rig);
        rig.click_chip(Filter::Actions);
        assert_eq!(rig.state().2, DECLARED);
        let (x, y) = list_row(2, 1);
        rig.click(x, y);
        assert_eq!(
            (rig.ran(), rig.panels_closed()),
            (vec!["fake.awake".into()], 0)
        );
        assert_eq!(rig.word(2).as_deref(), Some("On"));
        assert_eq!(rig.state().2, DECLARED);
        rig.click(x, y);
        assert_eq!(rig.ran().len(), 1, "guarded");
        rig.advance(OPEN_GUARD);
        rig.window.simulate_input("mail");
        assert_eq!(rig.state().2, ["action:fake.mail"], "the filter stays");
        rig.keys("escape");
        let (x, y) = list_row(0, 1);
        rig.click(x, y);
        assert_eq!(rig.ran(), ["fake.awake", "fake.zoom"]);
        assert_eq!(rig.panels_closed(), 1);
    }

    /// Three actions, the second of an app's title.
    fn three_actions(rig: &mut Rig) {
        rig.fake(|fake| {
            fake.offered = vec![
                action("fake.zoom", "Zoom", None),
                action("fake.mail", "Mail", Some(false)),
                action("fake.awake", "Awake", Some(false)),
            ];
        });
    }

    const DECLARED: [&str; 3] = ["action:fake.zoom", "action:fake.mail", "action:fake.awake"];

    #[gpui::test]
    fn a_chip_filters_keeps_the_text_and_selects_the_first_tile(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-chips", Presentation::Window, cx);
        three_actions(&mut rig);
        assert_eq!(
            (rig.filter(), rig.state().2),
            (Filter::All, ALL.map(String::from).to_vec())
        );
        rig.keys("right right");
        rig.click_chip(Filter::Actions);
        let declared = DECLARED.map(String::from).to_vec();
        assert_eq!(rig.state(), ("".into(), 0, declared.clone()));
        rig.keys("right");
        rig.click_chip(Filter::Actions);
        assert_eq!(rig.state().1, 1, "the chosen one again changes nothing");
        assert!(rig.field_focused());
        rig.window.simulate_input("mail");
        assert_eq!(rig.state().2, ["action:fake.mail"]);
        for (filter, keys) in [
            (Filter::Apps, &["org.a.mail"][..]),
            (Filter::All, &["action:fake.mail", "org.a.mail"]),
            (Filter::Actions, &["action:fake.mail"]),
        ] {
            rig.keys("right");
            rig.click_chip(filter);
            assert_eq!(rig.filter(), filter);
            let keys: Vec<String> = keys.iter().map(|key| key.to_string()).collect();
            assert_eq!(rig.state(), ("mail".into(), 0, keys), "{filter:?}");
            assert!(rig.field_focused(), "{filter:?}");
        }
        rig.window.simulate_input("qqqq");
        for filter in Filter::ALL {
            rig.click_chip(filter);
            let line = match filter {
                // The card that offers folders stands there.
                Filter::Files => None,
                _ => Some(StateLine::NoMatch(filter)),
            };
            assert_eq!(rig.line(), line);
        }
        rig.click_chip(Filter::Actions);
        rig.keys("escape");
        assert_eq!(rig.filter(), Filter::Actions, "Escape clears the text only");
        assert_eq!(rig.state().2, declared);
        assert!(rig.ran().is_empty() && rig.launched().is_empty());
    }

    #[gpui::test]
    fn enter_opens_the_selected_tile_of_the_filter(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-chip-enter", Presentation::Window, cx);
        three_actions(&mut rig);
        rig.window.simulate_input("mail");
        rig.click_chip(Filter::Apps);
        rig.keys("enter");
        assert_eq!((rig.launched().len(), rig.ran().len()), (1, 0));
        assert_eq!((rig.filter(), rig.state().0.as_str()), (Filter::Apps, ""));
        rig.advance(OPEN_GUARD);
        rig.window.simulate_input("mail");
        rig.click_chip(Filter::Actions);
        rig.keys("enter");
        assert_eq!((rig.launched().len(), rig.ran().len()), (1, 1));
    }

    #[gpui::test]
    fn a_new_opening_starts_with_all_and_keeps_the_text(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-chip-reopen", Presentation::Popover, cx);
        three_actions(&mut rig);
        rig.window.simulate_input("mail");
        rig.click_chip(Filter::Actions);
        rig.keys("backspace");
        assert_eq!(rig.filter(), Filter::Actions, "typing changes no filter");
        rig.reopen();
        assert_eq!(rig.filter(), Filter::All);
        let keys = ["action:fake.mail", "org.a.mail"].map(String::from);
        assert_eq!(rig.state(), ("mai".into(), 0, keys.to_vec()));
    }

    #[gpui::test]
    fn a_used_action_moves_when_the_filter_changes_but_never_in_the_list_of_all_actions(
        cx: &mut TestAppContext,
    ) {
        let mut rig = Rig::ready("launcher-ui-chip-order", Presentation::Window, cx);
        three_actions(&mut rig);
        rig.click_chip(Filter::Actions);
        let (x, y) = first_row(2, 1);
        rig.click(x, y);
        assert_eq!(rig.ran(), ["fake.awake"]);
        assert_eq!(rig.state().2, DECLARED);
        rig.click_chip(Filter::All);
        assert_eq!(rig.state().2[0], "action:fake.awake", "the most used one");
        rig.click_chip(Filter::Apps);
        assert_eq!(rig.state().2, ALL, "no action among the most used apps");
        rig.click_chip(Filter::Actions);
        assert_eq!(rig.state().2, DECLARED);
    }

    #[gpui::test]
    fn without_any_action_the_list_of_actions_says_so(cx: &mut TestAppContext) {
        let system = FakeSystem::new(&APPS);
        let mut rig = Rig::open("launcher-ui-no-actions", system, Presentation::Popover, cx);
        rig.window.update(|window, cx| {
            let view = rig.view.clone();
            view.update(cx, |view, cx| view.choose(Filter::Actions, window, cx));
        });
        rig.window.run_until_parked();
        assert!(rig.service.launcher.snapshot().loading);
        assert_eq!(
            rig.line(),
            Some(StateLine::NoActions),
            "not \"Looking for apps\""
        );
        rig.work();
        assert_eq!(rig.line(), Some(StateLine::NoActions));
        three_actions(&mut rig);
        assert_eq!((rig.state().2.len(), rig.line()), (3, None));
        rig.fake(|fake| fake.off = true);
        assert_eq!(
            rig.line(),
            Some(StateLine::NoActions),
            "every feature is off"
        );
    }

    #[gpui::test]
    fn tab_reaches_the_chips_and_space_or_enter_choose(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-chip-keys", Presentation::Window, cx);
        three_actions(&mut rig);
        for (keys, filter) in [
            ("tab tab space", Filter::Apps),
            ("tab tab tab enter", Filter::Actions),
            ("tab space", Filter::All),
            ("tab tab tab shift-tab enter", Filter::Apps),
        ] {
            rig.keys(keys);
            assert_eq!(rig.filter(), filter, "{keys}");
            assert!(rig.field_focused(), "{keys}");
        }
        assert!(rig.launched().is_empty() && rig.ran().is_empty());
        rig.keys("tab");
        assert!(!rig.field_focused());
        rig.keys("right down");
        assert_eq!(rig.state().1, 3, "the arrows stay with the tiles");
        rig.keys("shift-tab enter");
        assert_eq!(rig.launched(), ["z"], "Enter in the field opens");
    }

    impl Rig {
        /// Makes the window `width` wide and as high as the section wants to be there.
        fn fit(&mut self, width: f32) {
            // Twice: the rows follow the width one frame later.
            for _ in 0..2 {
                let height = self.height();
                self.window.simulate_resize(size(px(width), px(height)));
                self.window.run_until_parked();
                self.window.update(|window, _| window.refresh());
                self.window.run_until_parked();
            }
        }

        fn height(&mut self) -> f32 {
            self.window.read(|cx| self.view.read(cx).height())
        }
    }

    #[gpui::test]
    fn the_list_fits_under_all_rows_of_chips_in_every_language(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-chip-row", Presentation::Window, cx);
        let runs = i18n::LANGUAGES
            .iter()
            .flat_map(|language| [308.0, 356.0].map(|width| (language.code, width)))
            .chain([("en", 420.0), ("en", 1200.0)]);
        let mut wrapped = Vec::new();
        for (code, width) in runs {
            let at = format!("{code} at {width}");
            rig.window.update(|_, cx| cx.set_global(ShownLocale(code)));
            rig.fit(width);
            let chips = Filter::ALL.map(|filter| rig.chip(filter));
            for chip in &chips {
                assert_eq!(chip.size.height, px(logic::CHIP_HEIGHT), "{at}");
                assert!(chip.left() >= px(0.0) && chip.right() <= px(width), "{at}");
            }
            for (one, next) in chips.iter().zip(&chips[1..]) {
                let beside = next.top() == one.top() && next.left() > one.right();
                let below = next.top() == one.bottom() + px(tokens::GAP) && next.left() == px(0.0);
                assert!(beside || below, "{at}: {one:?}, {next:?}");
            }
            let mut tops = chips.map(|chip| chip.top()).to_vec();
            tops.dedup();
            let view = rig.view.clone();
            let counted = rig.window.read(|cx| view.read(cx).chip_rows);
            assert_eq!(tops.len(), counted, "{at}: drawn and counted");
            if counted > 1 {
                wrapped.push((code, width as u32));
            }
            let mut bounds = |id| rig.window.debug_bounds(id).expect("drawn");
            let first = bounds("launcher-All-org.a.mail");
            let under = chips[chips.len() - 1].bottom() + px(tokens::GAP);
            assert_eq!(first.top(), under + px(logic::HEADING_HEIGHT), "{at}");
            let last = bounds("launcher-All-z");
            let height = rig.height();
            assert_eq!(last.bottom(), px(height), "{at}: neither cut nor spare");
            let before = rig.window.read(|cx| {
                let model = rig.model.read(cx);
                model.first_height(Layout::Grid, width, cx)
            });
            assert_eq!(before, height, "{at}: before the view exists");
        }
        assert!(wrapped.contains(&("ru", 308)), "{wrapped:?}");
        assert!(!wrapped.iter().any(|(code, _)| *code == "en"));
    }

    #[gpui::test]
    fn a_choice_moves_no_chip(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-chip-choice", Presentation::Window, cx);
        for code in ["en", "ru"] {
            rig.window.update(|_, cx| cx.set_global(ShownLocale(code)));
            rig.fit(308.0);
            let before = Filter::ALL.map(|filter| rig.chip(filter));
            for chosen in Filter::ALL {
                rig.click_chip(chosen);
                assert_eq!(rig.window.read(|cx| rig.view.read(cx).filter), chosen);
                let after = Filter::ALL.map(|filter| rig.chip(filter));
                assert_eq!(after, before, "{code}: {chosen:?}");
            }
        }
    }

    /// A ready section with a source of phrases.
    fn with_phrases(name: &str, cx: &mut TestAppContext) -> (Rig, Rc<FakePhrases>) {
        let fake = cx.update(FakePhrases::install);
        (Rig::ready(name, Presentation::Window, cx), fake)
    }

    impl Rig {
        fn mic(&mut self) -> Mic {
            self.window.read(|cx| self.view.read(cx).phrase.mic(cx))
        }

        fn click_mic(&mut self) {
            let center = self.window.debug_bounds("launcher-mic").expect("drawn");
            self.click(center.center().x.into(), center.center().y.into());
        }

        /// Moves the phrase heard now on, as the source does.
        fn hears(&mut self, fake: &FakePhrases, hearing: Hearing) {
            fake.now(hearing);
            self.tell(fake);
        }

        fn tell(&mut self, fake: &FakePhrases) {
            self.window.update(|_, cx| fake.tell(cx));
            self.work();
        }

        /// The line under the field, which is drawn when there is one.
        fn phrase_line(&mut self) -> Option<String> {
            let line = self.window.read(|cx| self.view.read(cx).phrase_line(cx));
            let drawn = self.window.debug_bounds("launcher-phrase-line").is_some();
            assert_eq!(drawn, line.is_some());
            line
        }
    }

    fn heard(text: &str) -> Hearing {
        Hearing::Done(Ok(text.into()))
    }

    fn not_heard(why: &str) -> Hearing {
        Hearing::Done(Err(why.into()))
    }

    const LISTENING: &str = "Listening… Click to stop";

    #[gpui::test]
    fn the_microphone_stands_at_the_edge_and_only_while_phrases_are_offered(
        cx: &mut TestAppContext,
    ) {
        let (mut rig, fake) = with_phrases("launcher-ui-mic-place", cx);
        let place = rig.window.debug_bounds("launcher-mic").expect("drawn");
        assert_eq!(place.size, size(px(MIC_SIZE), px(MIC_SIZE)));
        assert!(place.top() >= px(0.0) && place.bottom() <= px(logic::SEARCH_HEIGHT));
        rig.window.simulate_input("zed");
        assert_eq!(rig.window.debug_bounds("launcher-mic"), Some(place));
        rig.click(f32::from(place.left()) - 14.0, logic::SEARCH_HEIGHT / 2.0);
        assert_eq!(rig.state().0, "", "Clear is before it");
        assert_eq!(fake.calls(), [] as [&str; 0]);
        fake.offer.set(Offer::Absent);
        rig.tell(&fake);
        assert_eq!(rig.window.debug_bounds("launcher-mic"), None);
        fake.offer.set(Offer::NeedsSetup);
        rig.tell(&fake);
        assert_eq!(rig.window.debug_bounds("launcher-mic"), Some(place));
        rig.click_mic();
        assert_eq!(fake.calls(), ["set up"]);
        assert_eq!(rig.phrase_line(), None);
    }

    #[gpui::test]
    fn a_phrase_replaces_the_text_selects_the_first_tile_and_opens_nothing(
        cx: &mut TestAppContext,
    ) {
        let (mut rig, fake) = with_phrases("launcher-ui-mic-heard", cx);
        rig.window.simulate_input("i");
        rig.click_mic();
        assert_eq!(
            (rig.mic(), rig.phrase_line()),
            (Mic::Listening, Some(LISTENING.into()))
        );
        rig.keys("right right");
        assert_eq!((rig.state().0.as_str(), rig.state().1), ("i", 2));
        assert_eq!(rig.mic(), Mic::Listening, "a step types nothing");
        rig.hears(&fake, heard("Siri."));
        let siri = vec!["com.siri.one".into(), "com.siri.two".into()];
        assert_eq!(rig.state(), ("Siri.".into(), 0, siri));
        assert_eq!((rig.mic(), rig.phrase_line()), (Mic::Idle, None));
        assert!(rig.launched().is_empty() && rig.ran().is_empty());
        assert!(fake.slot.borrow().is_none(), "the source keeps no text");
        rig.keys("enter");
        assert!(rig.launched().is_empty(), "held: the list came by itself");
        rig.advance(OPEN_GUARD);
        rig.keys("enter");
        assert_eq!(rig.launched(), ["com.siri.one"]);
    }

    #[gpui::test]
    fn typing_after_a_phrase_frees_the_tiles(cx: &mut TestAppContext) {
        let (mut rig, fake) = with_phrases("launcher-ui-mic-then-typed", cx);
        rig.click_mic();
        rig.hears(&fake, heard("Sir"));
        rig.keys("enter");
        assert!(rig.launched().is_empty());
        rig.window.simulate_input("i");
        rig.keys("enter");
        assert_eq!(rig.launched().len(), 1);
    }

    #[gpui::test]
    fn a_second_click_stops_and_one_while_decoding_does_nothing(cx: &mut TestAppContext) {
        let (mut rig, fake) = with_phrases("launcher-ui-mic-stop", cx);
        rig.click_mic();
        assert!(rig.field_focused(), "start");
        rig.click_mic();
        assert!(rig.field_focused(), "stop");
        assert_eq!(fake.calls(), ["start 1", "stop 1"]);
        rig.hears(&fake, Hearing::Decoding);
        let decoding = Some("Recognizing the phrase…".to_string());
        assert_eq!(
            (rig.mic(), rig.phrase_line()),
            (Mic::Decoding, decoding.clone())
        );
        rig.window.update(|window, cx| window.blur(cx));
        rig.click_mic();
        assert!(rig.field_focused(), "decoding");
        assert_eq!(fake.calls(), [] as [&str; 0]);
        assert_eq!((rig.mic(), rig.phrase_line()), (Mic::Decoding, decoding));
        rig.hears(&fake, heard("mail"));
        rig.window.simulate_input("s");
        assert_eq!(rig.state().0, "mails", "typed on after the phrase");
    }

    #[gpui::test]
    fn no_text_keeps_the_typed_one_and_says_why_until_the_next_step(cx: &mut TestAppContext) {
        let (mut rig, fake) = with_phrases("launcher-ui-mic-nothing", cx);
        rig.window.simulate_input("ze");
        for why in ["nothing heard", "busy", "no microphone"] {
            rig.click_mic();
            assert_eq!(
                rig.phrase_line(),
                Some(LISTENING.into()),
                "a click ends the reason"
            );
            rig.hears(&fake, not_heard(why));
            assert_eq!(rig.phrase_line(), Some(why.into()));
            assert_eq!(rig.state(), ("ze".into(), 0, vec!["z".into()]));
        }
        rig.window.simulate_input("d");
        assert_eq!(rig.phrase_line(), None, "typing ends it");
        fake.refuse.set(true);
        rig.click_mic();
        assert_eq!(
            (rig.mic(), rig.phrase_line()),
            (Mic::Idle, Some("blocked".into()))
        );
        rig.reopen();
        assert_eq!((rig.state().0, rig.phrase_line()), ("zed".into(), None));
        rig.click_mic();
        rig.keys("escape");
        assert_eq!((rig.state().0, rig.phrase_line()), ("".into(), None));
    }

    #[gpui::test]
    fn typing_ends_the_phrase_and_a_late_result_leaves_the_text(cx: &mut TestAppContext) {
        let (mut rig, fake) = with_phrases("launcher-ui-mic-typed", cx);
        let mail = || ("mail".to_string(), 0, vec!["org.a.mail".to_string()]);
        for (owner, decoding, late) in [
            (1, false, heard("zed")),
            (2, true, heard("zed")),
            (3, true, not_heard("nothing heard")),
        ] {
            rig.click_mic();
            if decoding {
                rig.hears(&fake, Hearing::Decoding);
            }
            rig.window.simulate_input("mail");
            assert_eq!((rig.mic(), rig.phrase_line()), (Mic::Idle, None));
            let calls = [format!("start {owner}"), format!("cancel {owner}")];
            assert_eq!(fake.calls(), calls);
            *fake.slot.borrow_mut() = Some((owner, late));
            rig.tell(&fake);
            assert_eq!((rig.state(), rig.phrase_line()), (mail(), None));
            rig.keys("escape");
        }
        rig.window.simulate_input("mail");
        rig.click_mic();
        rig.keys("backspace");
        assert_eq!((rig.state().0.as_str(), rig.mic()), ("mai", Mic::Idle));
        rig.click_mic();
        let mic = rig.window.debug_bounds("launcher-mic").expect("drawn");
        rig.click(f32::from(mic.left()) - 14.0, logic::SEARCH_HEIGHT / 2.0);
        assert_eq!(
            (rig.state().0.as_str(), rig.mic()),
            ("", Mic::Idle),
            "clear"
        );
    }

    #[gpui::test]
    fn a_phrase_leaves_the_text_an_input_method_composes(cx: &mut TestAppContext) {
        let (mut rig, fake) = with_phrases("launcher-ui-mic-composing", cx);
        let field = rig.window.read(|cx| rig.view.read(cx).search.clone());
        let compose = |rig: &mut Rig, text: &str| {
            rig.window.update(|window, cx| {
                field.update(cx, |field, cx| {
                    field.replace_and_mark_text_in_range(None, text, None, window, cx);
                });
            });
            rig.work();
        };
        let value = |rig: &mut Rig| rig.window.read(|cx| field.read(cx).value().to_string());
        for late in [heard("zed"), not_heard("nothing heard")] {
            rig.window.simulate_input("ma");
            rig.click_mic();
            compose(&mut rig, "i");
            assert_eq!(rig.mic(), Mic::Listening, "nothing is committed yet");
            rig.hears(&fake, late);
            assert_eq!(value(&mut rig), "mai");
            assert_eq!((rig.mic(), rig.phrase_line()), (Mic::Idle, None));
            assert!(fake.slot.borrow().is_none(), "the source keeps no text");
            // What the input method commits takes the place of what it composed.
            rig.window.update(|window, cx| {
                field.update(cx, |field, cx| {
                    field.replace_text_in_range(None, "il", window, cx);
                });
            });
            rig.work();
            assert_eq!(rig.state(), ("mail".into(), 0, vec!["org.a.mail".into()]));
            rig.keys("escape");
        }
        // Given up, a composition holds no phrase back.
        rig.click_mic();
        compose(&mut rig, "i");
        compose(&mut rig, "");
        rig.hears(&fake, heard("zed"));
        assert_eq!(rig.state(), ("zed".into(), 0, vec!["z".into()]));
    }

    #[gpui::test]
    fn escape_ends_the_listening_first_and_then_clears(cx: &mut TestAppContext) {
        let (mut rig, fake) = with_phrases("launcher-ui-mic-escape", cx);
        for (owner, text, decoding) in [
            (1, "", false),
            (2, "", true),
            (3, "zed", false),
            (4, "zed", true),
        ] {
            rig.window.simulate_input(text);
            rig.click_mic();
            if decoding {
                rig.hears(&fake, Hearing::Decoding);
            }
            rig.keys("escape");
            assert_eq!((rig.mic(), rig.phrase_line()), (Mic::Idle, None));
            assert_eq!(rig.state().0, text, "that Escape does nothing else");
            assert_eq!(rig.closed.get(), 0);
            let calls = [format!("start {owner}"), format!("cancel {owner}")];
            assert_eq!(fake.calls(), calls);
            *fake.slot.borrow_mut() = Some((owner, heard("mail")));
            rig.tell(&fake);
            assert_eq!(rig.state().0, text, "a late text");
            if !text.is_empty() {
                rig.keys("escape");
                assert_eq!((rig.state().0.as_str(), rig.closed.get()), ("", 0));
            }
        }
        rig.keys("escape");
        assert_eq!(rig.closed.get(), 1, "nothing left to end or clear");
    }

    #[gpui::test]
    fn hiding_the_section_ends_the_listening_and_drops_a_late_text(cx: &mut TestAppContext) {
        let (mut rig, fake) = with_phrases("launcher-ui-mic-hidden", cx);
        rig.window.simulate_input("zed");
        rig.click_mic();
        rig.surface.update(&mut rig.window, |surface, cx| {
            surface.shown = false;
            cx.notify();
        });
        rig.window.run_until_parked();
        assert_eq!(
            fake.calls(),
            ["start 1", "cancel 1"],
            "at once, not at the next opening"
        );
        *fake.slot.borrow_mut() = Some((1, heard("mail")));
        rig.tell(&fake);
        rig.reopen();
        assert_eq!((rig.mic(), rig.phrase_line()), (Mic::Idle, None));
        assert_eq!(rig.state(), ("zed".into(), 0, vec!["z".into()]));
        rig.click_mic();
        rig.window.update(|window, _| window.remove_window());
        rig.window.run_until_parked();
        assert_eq!(fake.calls(), ["start 2", "cancel 2"], "the window closed");
    }

    #[gpui::test]
    fn a_released_section_ends_its_listening(cx: &mut TestAppContext) {
        let (mut rig, fake) = with_phrases("launcher-ui-mic-released", cx);
        let model = rig.model.clone();
        rig.window.update(|window, cx| {
            let close: CloseSection = Rc::new(|_, _| {});
            let never_drawn =
                cx.new(|cx| LauncherSection::new(model, close, Presentation::Island, window, cx));
            never_drawn.update(cx, |section, cx| section.click_mic(window, cx));
            assert_eq!(fake.calls(), ["start 1"]);
        });
        assert_eq!(fake.calls(), ["cancel 1"]);
    }

    #[gpui::test]
    fn opening_an_app_ends_the_listening(cx: &mut TestAppContext) {
        let (mut rig, fake) = with_phrases("launcher-ui-mic-open", cx);
        rig.click_mic();
        rig.keys("enter");
        assert_eq!(rig.launched(), ["org.a.mail"]);
        assert_eq!(fake.calls(), ["start 1", "cancel 1"]);
        assert_eq!((rig.mic(), rig.phrase_line()), (Mic::Idle, None));
    }

    #[gpui::test]
    fn of_two_fields_only_the_one_clicked_gets_the_text(cx: &mut TestAppContext) {
        let (mut rig, fake) = with_phrases("launcher-ui-mic-two", cx);
        let mut other = Phrase::default();
        rig.window.update(|_, cx| other.click(cx)).unwrap();
        rig.hears(&fake, heard("other"));
        assert_eq!((rig.state().0, rig.mic()), ("".into(), Mic::Idle));
        let taken = rig.window.update(|_, cx| other.take(cx));
        assert_eq!(taken, Some(Ok("other".into())));
        rig.click_mic();
        fake.now(heard("zed"));
        assert_eq!(rig.window.update(|_, cx| other.take(cx)), None);
        rig.tell(&fake);
        assert_eq!(rig.state().0, "zed");
    }

    #[gpui::test]
    fn a_phrase_keeps_the_chosen_filter(cx: &mut TestAppContext) {
        let (mut rig, fake) = with_phrases("launcher-ui-mic-filter", cx);
        rig.fake(|fake| fake.offered = vec![action("fake.mail", "Mail awake", None)]);
        rig.click_chip(Filter::Actions);
        rig.click_mic();
        rig.hears(&fake, heard("Mail."));
        assert_eq!(rig.filter(), Filter::Actions);
        assert_eq!(rig.state().2, ["action:fake.mail"]);
    }

    #[gpui::test]
    fn the_phrase_line_moves_the_list_down_by_its_height(cx: &mut TestAppContext) {
        let (mut rig, _fake) = with_phrases("launcher-ui-mic-height", cx);
        let height = |rig: &mut Rig| rig.window.read(|cx| rig.view.read(cx).height());
        let before = (rig.chip(Filter::All).top(), height(&mut rig));
        rig.click_mic();
        let more = logic::PHRASE_LINE_HEIGHT + tokens::GAP;
        let after = (rig.chip(Filter::All).top(), height(&mut rig));
        assert_eq!(after, (before.0 + px(more), before.1 + more));
    }

    #[gpui::test]
    fn a_long_reason_takes_two_lines_and_a_longer_one_no_more(cx: &mut TestAppContext) {
        let (mut rig, fake) = with_phrases("launcher-ui-mic-wrap", cx);
        let height = |rig: &mut Rig| rig.window.read(|cx| rig.view.read(cx).height());
        let before = (rig.chip(Filter::All).top(), height(&mut rig));
        let long = "Nothing heard. Say the phrase again, a little closer.".to_string();
        for (why, lines) in [("busy", 1), (&long, 2), (&long.repeat(9), 2), ("busy", 1)] {
            rig.click_mic();
            rig.hears(&fake, not_heard(why));
            let line = rig.window.debug_bounds("launcher-phrase-line").unwrap();
            let text = logic::phrase_height(lines);
            assert_eq!(line.size.height, px(text), "{why}");
            let more = text + tokens::GAP;
            let after = (rig.chip(Filter::All).top(), height(&mut rig));
            assert_eq!(after, (before.0 + px(more), before.1 + more), "{why}");
        }
        rig.window.simulate_input("z");
        assert_eq!(rig.chip(Filter::All).top(), before.0);
        assert_eq!(rig.window.read(|cx| rig.view.read(cx).phrase_lines), 0);
    }

    #[test]
    fn the_texts_follow_the_filter() {
        let texts = |files| {
            Filter::ALL.map(|filter| (filter_name(filter, "en"), placeholder(filter, files)))
        };
        let expected = [
            ("All", "Search apps, actions and files"),
            ("Apps", "Search apps"),
            ("Actions", "Search actions"),
            ("Files", "Search files"),
        ];
        let mut expected = expected.map(|(a, b)| (a.to_string(), b.to_string()));
        assert_eq!(texts(FileState::Ready), expected);
        assert_eq!(texts(FileState::Reading), expected);
        expected[0].1 = "Search apps and actions".into();
        assert_eq!(texts(FileState::NotSetUp), expected);
        assert_eq!(texts(FileState::Off), expected);
        assert_eq!(texts(FileState::NoFolders), expected);
    }
}
