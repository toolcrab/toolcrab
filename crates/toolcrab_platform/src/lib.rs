//! Portable access to OS services. The public API has no OS types in it; each backend module
//! holds the OS-specific code, and all `unsafe` / FFI lives in those modules.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::Result;

/// The app's id, as the macOS bundle id, which the bundle script repeats; on Linux the windows'
/// WM_CLASS, which the desktop matches to `<APP_ID>.desktop` for the dock icon, and the icon name.
pub const APP_ID: &str = if cfg!(debug_assertions) {
    "org.toolcrab.Toolcrab.dev"
} else {
    "org.toolcrab.Toolcrab"
};

mod app_bundle;
mod app_group;
mod app_id;
mod app_list;
mod audio;
mod capabilities;
mod cloud;
mod dirs;
mod double_tap;
pub mod equalizer;
pub mod error_kind;
mod file_runs;
mod geometry;
mod hidden;
mod hotkey;
pub mod keeper;
mod launch;
pub mod linux;
pub mod login_item;
#[cfg(target_os = "macos")]
mod macos;
pub mod media;
mod network;
mod os_entry;
pub mod os_words;
mod own_program;
pub mod own_windows;
pub mod owner_only;
pub mod pasteboard_kind;
mod plist;
mod process;
pub mod removal_watch;
mod select_gesture;
#[cfg_attr(
    not(any(target_os = "macos", target_os = "windows")),
    allow(
        dead_code,
        reason = "only macOS and Windows read a selection through an accessibility API; its tests run on every OS"
    )
)]
mod select_read;
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "only macOS reads a web selection block by block; its tests run on every OS"
    )
)]
mod selection_text;
pub mod sizes;
pub mod spectrum;
pub mod tray_mark;
#[cfg(unix)]
mod unix;
mod user_folders;
pub mod windows;

pub use app_bundle::{
    RunningBundle, bundle_of, bundle_running_at, move_to_trash, read_only_volume, running_bundle,
};
pub use app_group::{AppGroup, app_group_of, macos_app_group};
pub use app_id::{AppId, AppIdKind};
pub use app_list::AppListing;
pub use audio::{
    AUDIBLE_THRESHOLD, AppInfo, AudioProcess, AudioSide, AudioSnapshot, AudioSource, AudioWatch,
    BoostProblem, ChannelGains, ControlState, DefaultDevice, DeviceFacts, MAX_MERGE, MERGE_WINDOW,
    Mixdown, OWN_DEVICE_PREFIX, OnAudioUpdate, OutputDevice, SampleFormat, TAP_FADE, TapCounters,
    TapError, TapGain, TapLevels, TapMeter, Transport, VolumeTap, audible_within, balance_of_sides,
    bluetooth_address, checked_balance, clamp_volume, fade_frames, input_peak, is_listed_output,
    merge_burst, one_bluetooth_headset, peak_of_bytes, rebased_before, relative_level,
    sides_with_balance, unique_apps,
};

pub use capabilities::{
    Capabilities, Capability, Permission, Support, Unsupported, capabilities, is_unsupported,
    on_capabilities_changed,
};
pub use cloud::{
    forbid_downloads_on_this_thread, is_cloud_only, is_cloud_only_by_path, macos_cloud_only,
    windows_cloud_only, windows_cloud_only_by_path,
};
pub use dirs::{AppDirs, app_dirs, macos_dirs, windows_dirs, xdg_dirs};
pub use double_tap::{DoubleTap, GAP_MAX, TAP_MAX, TapInput, TapKey};
pub use file_runs::{file_runs, linux_file_runs, macos_file_runs, windows_file_runs};
pub use geometry::{
    Caret, CaretSide, Display, DisplayId, LocalRect, MAX_CARET_HEIGHT, MAX_FIELD_HEIGHT,
    SELECTION_REACH, below_selection, bottom_centre, caret_clearance, caret_known, caret_side,
    click_anchor, display_holding, display_under, near_caret, near_selection, preferred_side,
    pushed_in, within_reach,
};
pub use hidden::{is_marked_hidden, macos_marked_hidden, windows_marked_hidden};
pub use hotkey::{
    Hotkey, HotkeyBinding, HotkeyEvent, HotkeyRequest, HotkeyTaken, Hotkeys, HotkeysState,
    HotkeysStatus, Key, KeySide, ModifierKey, Modifiers, bind_each, hotkeys_one_by_one,
    pick_key_code,
};
#[cfg(target_os = "windows")]
pub use launch::no_console_window;
pub use launch::{
    ChildGuard, RevealTarget, files_by_folder, output_within, reveal_target, spawn_and_reap,
    spawn_detached, spawn_detached_and_check,
};
pub use login_item::{
    LoginAction, LoginCommand, LoginEntry, LoginItem, ProgramProblem, login_action,
    login_recheck_action,
};
pub use network::{
    is_network_folder, linux_mounts_that_can_go_away, linux_network_folder,
    mounts_that_can_go_away, windows_network_folder,
};
pub use os_entry::{EntryProgram, EntryRemoval, KeptFor, kept_for};
pub use os_words::{OsWords, os_words};
pub use own_program::{appimage_program, lasting_program, own_appimage};
pub use process::{
    ForceNeeded, Pid, StopMode, app_label, listen_address, nul_separated, walk_to_app,
};
pub use select_gesture::{
    DRAG_MIN, GestureInput, SETTLE, SelectGesture, pump_gestures, pump_gestures_except,
};
pub use user_folders::{
    UserFolders, macos_user_folders, user_folders, windows_user_folders, xdg_user_folders,
};

/// Mouse button that clicked the tray icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayButton {
    Left,
    Right,
}

/// A rectangle in the OS's global coordinates: logical points, origin at the top-left corner of the
/// primary screen, y down. Only the backend and [`Display::to_global`] / [`Display::to_local`] mean
/// them; a window is placed in a display's own coordinates ([`LocalRect`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// One entry of the tray icon's right-click menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayMenuItem {
    /// A clickable item; `id` comes back in [`TrayEvent::Menu`].
    Action {
        id: String,
        title: String,
    },
    Separator,
}

/// What happened on the tray icon.
#[derive(Debug, Clone, PartialEq)]
pub enum TrayEvent {
    /// A left click, or a right click when the tray has no menu.
    Click(TrayClick),
    /// The menu item with this id was chosen.
    Menu(String),
    /// The tray's menu is opening, on a host that draws the menu itself and says so (the
    /// AppIndicator host), or on Windows; the popover would otherwise stay open under it.
    MenuOpened,
}

/// The id of the menu item at `position` (its index in `items`), if that is an action item.
pub fn menu_choice(items: &[TrayMenuItem], position: isize) -> Option<&str> {
    let index = usize::try_from(position).ok()?;
    match items.get(index)? {
        TrayMenuItem::Action { id, .. } => Some(id),
        TrayMenuItem::Separator => None,
    }
}

/// A click on the tray icon.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrayClick {
    pub button: TrayButton,
    /// Frame of the tray icon, for placing a popover under it; `None` where the system gives
    /// no frame.
    pub anchor: Option<ScreenRect>,
    /// Where the system says the click was (global coordinates, as it reports them), where it gives
    /// no frame; a hint only, checked by [`click_anchor`].
    pub point: Option<(f64, f64)>,
}

/// The app's icon in the menu bar (system tray). Dropping it removes the icon.
pub trait Tray {
    /// The icon's frame now, for placing a popover under it without a click. `None` when the
    /// icon is not laid out (for example hidden by a full menu bar).
    fn anchor(&self) -> Option<ScreenRect>;

    /// Puts `menu` in place of the right-click menu. Main thread.
    fn set_menu(&self, menu: &[TrayMenuItem]) -> Result<()>;

    /// Shows `marks` on the icon, in the order given, or the plain icon for none. Where the
    /// icon has room for one mark only, the first shows. Main thread.
    fn set_marks(&self, marks: &[TrayMark]);
}

/// A state the tray icon shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayMark {
    /// The microphone is recording.
    Recording,
    /// A timer runs, with this many of [`TIMER_STEPS`] still left ([`TrayMark::timer`]).
    Timer(u8),
    /// The machine is kept awake.
    Awake,
    /// Something wants the user's attention (the highest is a warning).
    Warning,
    /// Something went wrong and wants the user's attention.
    Error,
    /// Something is there for the user (the highest is information).
    Info,
}

/// How many steps a timer's remaining part is quantised to, so the icon redraws at most this
/// often per timer.
pub const TIMER_STEPS: u8 = 24;

impl TrayMark {
    /// The mark of a timer with `left` (0–1; NaN counts as 0) of its time still to go.
    pub fn timer(left: f32) -> Self {
        TrayMark::Timer((left.clamp(0.0, 1.0) * f32::from(TIMER_STEPS)).round() as u8)
    }
}

/// Whether a click on the tray icon reaches the app as [`TrayEvent::Click`]. Where it does not
/// (GNOME opens the menu on a single click, and only a double or middle click reaches the app), the
/// menu is the way into the app, so it needs an entry that opens it.
pub fn tray_reports_clicks() -> bool {
    #[cfg(target_os = "macos")]
    return macos::tray_reports_clicks();

    #[cfg(target_os = "linux")]
    return linux::tray::tray_reports_clicks();

    #[cfg(target_os = "windows")]
    return windows::shell::tray_reports_clicks();

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    false
}

/// Adds the app's icon to the menu bar. A right click shows `menu` (when it is not empty);
/// `on_event` gets clicks and chosen menu items, on the main thread on macOS and on the tray's
/// own thread on Linux and Windows, so it only hands them on (to a channel the main thread reads).
/// Must be called on the main thread after the app has launched.
pub fn create_tray(
    menu: Vec<TrayMenuItem>,
    on_event: Box<dyn Fn(TrayEvent) + Send>,
) -> Result<Box<dyn Tray>> {
    #[cfg(target_os = "macos")]
    return macos::create_tray(menu, on_event);

    #[cfg(target_os = "linux")]
    return linux::tray::create_tray(menu, on_event);

    #[cfg(target_os = "windows")]
    return windows::shell::create_tray(menu, on_event);

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = (menu, on_event);
        Err(Unsupported("the tray").into())
    }
}

/// Runs `callback` on the main thread each time the running app is opened again: its Dock icon
/// is clicked or it is launched from Finder or `open`. Unlike GPUI's `on_reopen`, it also runs
/// while other windows of the app (the island) are on screen. Call once, on the main thread,
/// after the app has launched; the handler stays for the rest of the run.
pub fn on_reopen(callback: Box<dyn Fn()>) -> Result<()> {
    #[cfg(target_os = "macos")]
    return macos::on_reopen(callback);

    #[cfg(not(target_os = "macos"))]
    {
        let _ = callback;
        Err(Unsupported("reopening").into())
    }
}

/// Whether [`open_file`], [`reveal_files`] and [`reveal_in_file_manager`] work on this OS, so a
/// control that calls them can be left out.
pub const REVEALS_FILES: bool = cfg!(any(
    target_os = "macos",
    target_os = "linux",
    target_os = "windows"
));

/// Shows `path` in the file manager (Finder on macOS), or its folder when the file does not
/// exist yet. On macOS it may wait up to two seconds for the system's answer; without one by then
/// the file counts as shown.
pub fn reveal_in_file_manager(path: &std::path::Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    return macos::reveal_in_file_manager(path);

    #[cfg(target_os = "linux")]
    return linux::reveal_in_file_manager(path);

    #[cfg(target_os = "windows")]
    return match reveal_target(path, std::path::Path::exists)? {
        RevealTarget::Select(path) => reveal_files(&[path.to_path_buf()]),
        RevealTarget::OpenFolder(folder) => open_folder(folder),
    };

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = path;
        Err(Unsupported("revealing files").into())
    }
}

/// [`reveal_in_file_manager`], and whether that counts as shown. macOS and Windows: always
/// `Ok(true)`. Linux: `Ok(true)` once the file manager said it shows the file; `Ok(false)` while
/// it has not answered, or when only the folder was opened instead. `shown_late` then runs, on
/// another thread, if the file manager says so later or the folder opened; it is dropped without
/// a call when neither happens.
pub fn reveal_in_file_manager_answered(
    path: &std::path::Path,
    shown_late: impl FnOnce() + Send + 'static,
) -> Result<bool> {
    #[cfg(target_os = "linux")]
    return linux::reveal_in_file_manager_answered(path, shown_late);

    #[cfg(not(target_os = "linux"))]
    {
        let _ = shown_late;
        reveal_in_file_manager(path).map(|()| true)
    }
}

/// Sets a window's content height, keeping its top edge where it is. Main thread only.
pub fn set_window_height_keep_top(
    window: &dyn raw_window_handle::HasWindowHandle,
    height: f64,
) -> Result<()> {
    #[cfg(target_os = "macos")]
    return macos::set_window_height_keep_top(window, height);

    #[cfg(not(target_os = "macos"))]
    {
        let _ = (window, height);
        Err(Unsupported("window resizing").into())
    }
}

/// Keeps a window out of screenshots, screen recordings and screen sharing (`true`), or lets
/// them see it again (`false`, the default of a new window). Main thread only.
pub fn set_window_capture_hidden(
    window: &dyn raw_window_handle::HasWindowHandle,
    hidden: bool,
) -> Result<()> {
    #[cfg(target_os = "macos")]
    return macos::set_capture_hidden(window, hidden);

    #[cfg(target_os = "windows")]
    return windows::overlay::set_capture_hidden(window, hidden);

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (window, hidden);
        Err(Unsupported("hiding windows from screen capture").into())
    }
}

/// Why a folder was not kept out of backups.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackupExclusionError {
    /// This OS build has no way to do it; nothing was tried.
    Unsupported,
    Failed(String),
}

impl std::fmt::Display for BackupExclusionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BackupExclusionError::Unsupported => {
                f.write_str("excluding a folder from backups is not supported on this OS")
            }
            BackupExclusionError::Failed(reason) => f.write_str(reason),
        }
    }
}

impl std::error::Error for BackupExclusionError {}

/// Keeps the existing folder `dir`, and so everything in it, out of Time Machine backups. The
/// flag lives in the folder's own metadata: a folder deleted and made again is backed up again.
pub fn exclude_from_backup(dir: &std::path::Path) -> Result<(), BackupExclusionError> {
    #[cfg(target_os = "macos")]
    return macos::exclude_from_backup(dir);

    #[cfg(not(target_os = "macos"))]
    {
        let _ = dir;
        Err(BackupExclusionError::Unsupported)
    }
}

/// Makes `dir` (the owner's only) and asks the OS to leave it out of backups; call it at every
/// start, as a folder made anew has lost the flag. A failure is logged and changes nothing
/// else; an OS without such a flag is no failure.
pub fn keep_out_of_backups(dir: &std::path::Path) {
    keep_out_of_backups_with(dir, exclude_from_backup);
}

/// [`keep_out_of_backups`] with `exclude` in place of the OS call, for a caller whose tests stand
/// in for it.
pub fn keep_out_of_backups_with(
    dir: &std::path::Path,
    exclude: impl FnOnce(&std::path::Path) -> Result<(), BackupExclusionError>,
) {
    let result = owner_only::create_dirs(dir)
        .map_err(|error| {
            BackupExclusionError::Failed(format!("cannot create {}: {error}", dir.display()))
        })
        .and_then(|()| exclude(dir));
    if let Some(note) = backup_note(dir, &result) {
        log::warn!("{note}");
    }
}

/// The log line for a backup exclusion of `dir`: none when it worked or the OS has no such flag.
fn backup_note(dir: &std::path::Path, result: &Result<(), BackupExclusionError>) -> Option<String> {
    match result {
        Ok(()) | Err(BackupExclusionError::Unsupported) => None,
        Err(BackupExclusionError::Failed(reason)) => Some(format!(
            "{} is not excluded from backups: {reason}",
            dir.display()
        )),
    }
}

/// What one copy put on the pasteboard, already reduced to the one form worth keeping.
#[derive(Debug, Clone, PartialEq)]
pub enum PasteboardContent {
    Text(String),
    /// PNG bytes (other image formats are converted to PNG).
    Image(Vec<u8>),
    Files(Vec<PathBuf>),
}

/// The formatting that came with a text copy, as the copying app wrote it. Each flavour is kept
/// only when it is not empty and at most [`pasteboard_kind::MAX_RICH_BYTES`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RichText {
    /// `public.rtf` bytes.
    pub rtf: Option<Vec<u8>>,
    /// `public.html` bytes.
    pub html: Option<Vec<u8>>,
}

impl RichText {
    pub fn is_empty(&self) -> bool {
        self.rtf.is_none() && self.html.is_none()
    }
}

/// Result of reading the pasteboard.
#[derive(Debug, Clone, PartialEq)]
pub enum PasteboardRead {
    /// Nothing we can store (no text, image or files).
    Empty,
    /// The copying app marked the content as secret (`org.nspasteboard.ConcealedType`, or
    /// 1Password's own type); the content was not read.
    Concealed,
    /// The copying app marked the content as momentary or not copied by the user
    /// (`org.nspasteboard.TransientType`, `AutoGeneratedType` or an older transient type); the
    /// content was not read.
    Transient,
    Content {
        content: PasteboardContent,
        /// The app that named itself as the copy's source (`org.nspasteboard.source` on macOS, the
        /// clipboard owner's app on X11 and Windows); `None` when no app did (see
        /// [`Pasteboard::frontmost_app`]).
        source_app: Option<AppId>,
        /// Formatting next to text (always empty for images and files).
        rich: RichText,
    },
}

/// The error of a [`Pasteboard`] call that found the clipboard held by another app: worth trying
/// again shortly, unlike other failures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasteboardBusy;

impl std::fmt::Display for PasteboardBusy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("another app holds the clipboard")
    }
}

impl std::error::Error for PasteboardBusy {}

/// Whether `error` is, or was caused by, [`PasteboardBusy`].
pub fn is_pasteboard_busy(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| cause.is::<PasteboardBusy>())
}

/// The error, or context, of a [`Pasteboard::write`] that failed before it changed the clipboard: a
/// change seen meanwhile is another app's copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasteboardUntouched;

impl std::fmt::Display for PasteboardUntouched {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the clipboard was not changed")
    }
}

impl std::error::Error for PasteboardUntouched {}

/// Whether `error`, of a [`Pasteboard::write`], says the clipboard was not changed:
/// [`PasteboardUntouched`], or [`PasteboardBusy`] (the clipboard was never got).
pub fn is_pasteboard_untouched(error: &anyhow::Error) -> bool {
    error.downcast_ref::<PasteboardUntouched>().is_some() || is_pasteboard_busy(error)
}

/// The error of [`paste_into_frontmost`] / [`press_enter`] when the app in front runs as
/// administrator and Toolcrab does not: Windows would drop the keys without a word, so none are
/// sent. What was copied stays on the clipboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasteIntoElevated;

impl std::fmt::Display for PasteIntoElevated {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the app in front runs as administrator, so it takes no keys from Toolcrab")
    }
}

impl std::error::Error for PasteIntoElevated {}

/// Whether `error` is, or was caused by, [`PasteIntoElevated`].
pub fn is_paste_into_elevated(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| cause.is::<PasteIntoElevated>())
}

/// The system clipboard. Safe to use from a background thread.
pub trait Pasteboard: Send {
    /// A number that changes whenever the pasteboard content changes. It can also go down
    /// (for example when the pasteboard server restarts), so compare for inequality.
    fn change_count(&self) -> i64;

    /// Another app's copy was seen that [`Self::change_count`] does not count yet (X11 counts a
    /// copy once its owner changes settle), or the watch is down and a copy could go uncounted;
    /// false where every copy counts at once (the default).
    fn change_pending(&self) -> bool {
        false
    }

    /// The content changed since `count`, a [`Self::change_count`] read earlier, or is changing now
    /// ([`Self::change_pending`]): nothing may be written over it.
    fn changed_since(&self, count: i64) -> bool {
        self.change_count() != count || self.change_pending()
    }

    /// Reads the current content. When several forms are present, files win over an image and
    /// an image wins over text (a Finder copy also carries the file names as text).
    fn read(&self) -> Result<PasteboardRead>;

    /// [`Self::read`], given up after about the time given where the system lets a read wait on
    /// another app (X11); elsewhere [`Self::read`] itself (the default).
    fn read_within(&self, _limit: Duration) -> Result<PasteboardRead> {
        self.read()
    }

    /// Whether the pasteboard holds nothing at all: no type of any kind (X11: no owner), unlike
    /// [`PasteboardRead::Empty`], which also stands for content Toolcrab cannot read. False when
    /// the system cannot tell (the default).
    fn is_empty(&self) -> bool {
        false
    }

    /// The active app now: the likely author of a copy that names no source. `None` when
    /// unknown (the default, for pasteboards without apps).
    fn frontmost_app(&self) -> Option<AppId> {
        None
    }

    /// Replaces the pasteboard content: text as plain text (plus the flavours of `rich`), an image
    /// as PNG, files as file URLs (`rich` is ignored for both). `concealed` adds the
    /// `org.nspasteboard.ConcealedType` marker, so other clipboard managers skip the content. Bumps
    /// the change count like any copy: by exactly one on macOS and X11, by several on Windows (as
    /// many as the formats written and the ones the system adds). A failure that changed nothing
    /// says so ([`is_pasteboard_untouched`]).
    fn write(&self, content: &PasteboardContent, rich: &RichText, concealed: bool) -> Result<()>;

    /// [`Self::write`], then the change count it left: a later copy moves the count off it. Read
    /// right after [`Self::write`] returns (the default), so a copy counted in between is taken for
    /// part of the write; macOS gives the count of its own clear, which no later copy can share.
    fn write_counted(
        &self,
        content: &PasteboardContent,
        rich: &RichText,
        concealed: bool,
    ) -> Result<i64> {
        self.write(content, rich, concealed)?;
        Ok(self.change_count())
    }

    /// [`Self::write`] of `text` as plain text, with no formatting.
    fn write_text(&self, text: &str, concealed: bool) -> Result<()> {
        self.write(
            &PasteboardContent::Text(text.to_string()),
            &RichText::default(),
            concealed,
        )
    }

    /// Empties the pasteboard, so it reads as [`PasteboardRead::Empty`] and nothing pastes. Bumps
    /// the change count like a write. Fails where unsupported (the default).
    fn clear(&self) -> Result<()> {
        anyhow::bail!("this pasteboard cannot be cleared")
    }

    /// Writes `content` back, concealed, as what the user had on the pasteboard before Toolcrab's
    /// own momentary copy; [`Self::put_back_content`] tells it while it is still there.
    fn put_back(&self, content: &PasteboardContent, rich: &RichText) -> Result<()> {
        self.write(content, rich, true)?;
        *lock_put_back() = Some(PutBack {
            count: self.change_count(),
            content: content.clone(),
            rich: rich.clone(),
            exact: None,
        });
        Ok(())
    }

    /// Unless the pasteboard changed since `count` ([`Self::changed_since`]): writes `earlier` back
    /// as [`Self::put_back`] does, or empties it when `None`; whether it did.
    fn restore(
        &self,
        earlier: Option<(&PasteboardContent, &RichText)>,
        count: i64,
    ) -> Result<bool> {
        if self.changed_since(count) {
            return Ok(false);
        }
        match earlier {
            Some((content, rich)) => self.put_back(content, rich)?,
            None => self.clear()?,
        }
        Ok(true)
    }

    /// What [`Self::put_back`] wrote last, while the change count is still `count` (the one right
    /// after it), with its formatting; `None` for any other concealed content, such as a password
    /// manager's.
    fn put_back_content(&self, count: i64) -> Option<(PasteboardContent, RichText)> {
        lock_put_back()
            .as_ref()
            .filter(|put| put.count == count)
            .map(|put| (put.content.clone(), put.rich.clone()))
    }

    /// Records that Toolcrab's concealed copy at change count `count` stands for `earlier`, what
    /// the pasteboard held before it ([`keeper::copy_keeping`]); one record, the newest. Apart from
    /// [`Self::put_back_content`], which never answers for it.
    fn keep_earlier(&self, count: i64, earlier: &keeper::Earlier) {
        *lock_kept() = Some((count, earlier.clone()));
    }

    /// What [`Self::keep_earlier`] recorded, while the change count is still `count`; `None` for
    /// any other concealed content.
    fn kept_earlier(&self, count: i64) -> Option<keeper::Earlier> {
        lock_kept()
            .as_ref()
            .filter(|(at, _)| *at == count)
            .map(|(_, earlier)| earlier.clone())
    }

    /// Writes what [`Self::put_back`] wrote back as a plain copy while it is still on the
    /// pasteboard, for when this process ends: no later run tells it from another app's concealed
    /// copy.
    fn release_put_back(&self) -> Result<()> {
        let count = self.change_count();
        let exact = lock_put_back()
            .as_ref()
            .filter(|put| put.count == count)
            .and_then(|put| put.exact.clone());
        if let Some(exact) = exact {
            return self.write_snapshot(&exact, false);
        }
        match self.put_back_content(count) {
            Some((content, rich)) => self.write(&content, &rich, false),
            None => Ok(()),
        }
    }

    /// Every item and type on the pasteboard now with its raw bytes (promised data is asked
    /// for); `None` when they add up to more than `cap` bytes, or where unsupported (the
    /// default).
    fn snapshot(&self, cap: usize) -> Result<Option<PasteboardSnapshot>> {
        let _ = cap;
        Ok(None)
    }

    /// Replaces the content with `snapshot` exactly, plus the concealed marker when `concealed`;
    /// bumps the change count like [`Self::write`]. Fails where unsupported (the default).
    fn write_snapshot(&self, snapshot: &PasteboardSnapshot, concealed: bool) -> Result<()> {
        let _ = (snapshot, concealed);
        anyhow::bail!("this pasteboard cannot be written exactly")
    }

    /// Unless the pasteboard changed since `count`: writes `earlier` back exactly, concealed, as
    /// [`Self::put_back`] does ([`Self::put_back_content`] then tells `readable`, what Toolcrab
    /// read of it), or empties it when `earlier` holds no item; whether it did.
    fn restore_snapshot(
        &self,
        earlier: &PasteboardSnapshot,
        readable: Option<(&PasteboardContent, &RichText)>,
        count: i64,
    ) -> Result<bool> {
        if self.changed_since(count) {
            return Ok(false);
        }
        if earlier.items.is_empty() {
            self.clear()?;
            return Ok(true);
        }
        self.write_snapshot(earlier, true)?;
        *lock_put_back() = readable.map(|(content, rich)| PutBack {
            count: self.change_count(),
            content: content.clone(),
            rich: rich.clone(),
            exact: Some(earlier.clone()),
        });
        Ok(true)
    }
}

/// Every item on a pasteboard with each of its types and their raw bytes
/// ([`Pasteboard::snapshot`]).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PasteboardSnapshot {
    /// Per item, its types as the system names them, with their bytes.
    pub items: Vec<Vec<(String, Vec<u8>)>>,
}

impl PasteboardSnapshot {
    /// The bytes of every type of every item.
    pub fn bytes(&self) -> usize {
        self.items
            .iter()
            .flatten()
            .map(|(_, data)| data.len())
            .sum()
    }
}

/// The last [`Pasteboard::put_back`] on the system clipboard: the change count right after it and
/// its content. Process-wide, as every system pasteboard handle shares the one clipboard.
static PUT_BACK: std::sync::Mutex<Option<PutBack>> = std::sync::Mutex::new(None);

/// What a [`Pasteboard::put_back`] or [`Pasteboard::restore_snapshot`] wrote.
struct PutBack {
    /// The change count right after it.
    count: i64,
    content: PasteboardContent,
    rich: RichText,
    /// Every type as it was, when written exactly ([`Pasteboard::restore_snapshot`]).
    exact: Option<PasteboardSnapshot>,
}

fn lock_put_back() -> std::sync::MutexGuard<'static, Option<PutBack>> {
    PUT_BACK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The last [`Pasteboard::keep_earlier`] on the system clipboard: the change count right after the
/// kept copy and what it stands for. Process-wide, as [`PUT_BACK`].
static KEPT: std::sync::Mutex<Option<(i64, keeper::Earlier)>> = std::sync::Mutex::new(None);

fn lock_kept() -> std::sync::MutexGuard<'static, Option<(i64, keeper::Earlier)>> {
    KEPT.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The system's general pasteboard.
pub fn system_pasteboard() -> Result<Box<dyn Pasteboard>> {
    #[cfg(target_os = "macos")]
    return Ok(Box::new(macos::MacPasteboard));

    #[cfg(target_os = "linux")]
    return linux::system_pasteboard();

    #[cfg(target_os = "windows")]
    return windows::clipboard::system_pasteboard();

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    Err(Unsupported("the pasteboard").into())
}

/// A registered system-wide hotkey. Dropping it unregisters the hotkey.
pub trait HotkeyRegistration {}

/// Registers the app's hotkeys for the whole system, all at once. A desktop that lets the user pick
/// the keys (the Linux portal) keeps the pick per id and forgets ids left out, so pass the full set
/// at every start, [`HotkeyRequest::preferred`] `None` for an id without a key. `app_id` names the
/// app's installed `<app_id>.desktop`, which such a desktop needs. `on_event` may run on any
/// thread. Main thread only.
pub fn register_hotkeys(
    app_id: &str,
    requests: Vec<HotkeyRequest>,
    on_event: Box<dyn Fn(HotkeyEvent) + Send>,
) -> Box<dyn Hotkeys> {
    #[cfg(target_os = "macos")]
    {
        let _ = app_id;
        hotkeys_one_by_one(requests, on_event, macos::register_hotkey)
    }

    #[cfg(target_os = "linux")]
    return linux::register_hotkeys(app_id, requests, on_event);

    #[cfg(target_os = "windows")]
    {
        let _ = app_id;
        windows::hotkeys::register_hotkeys(requests, on_event)
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = (app_id, requests, on_event);
        Box::new(NoHotkeys)
    }
}

/// Whether [`grab_escape`] can take Escape here: on macOS and Windows. Not on Linux, where
/// system-wide keys go through the desktop's portal, which asks the user for each one.
pub fn escape_grab_offered() -> bool {
    cfg!(any(target_os = "macos", target_os = "windows"))
}

/// Whether a double tap of a modifier ([`Key::Twice`]) can be a hotkey here: on macOS and Windows.
/// Not on Linux, whose desktop portal has no double taps.
pub fn double_tap_offered() -> bool {
    cfg!(any(target_os = "macos", target_os = "windows"))
}

/// Takes a bare Escape from every app, the one in front too, until the registration is dropped;
/// each press runs `on_press` (on the main thread on macOS, on the hotkey thread on Windows). Fails
/// where [`escape_grab_offered`] is false and when another app holds the key. Main thread only.
pub fn grab_escape(on_press: Box<dyn Fn() + Send>) -> Result<Box<dyn HotkeyRegistration>> {
    let escape = Hotkey {
        modifiers: Modifiers::default(),
        key: Key::Escape,
    };
    #[cfg(target_os = "macos")]
    return macos::register_hotkey(escape, on_press);

    #[cfg(target_os = "windows")]
    {
        struct Held {
            _hotkeys: Box<dyn Hotkeys>,
        }
        impl HotkeyRegistration for Held {}
        const ID: &str = "escape";
        let hotkeys = windows::hotkeys::register_hotkeys(
            vec![HotkeyRequest {
                id: ID,
                description: String::new(),
                preferred: Some(escape),
            }],
            Box::new(move |event| {
                if matches!(event, HotkeyEvent::Pressed(_)) {
                    on_press();
                }
            }),
        );
        match hotkeys.status().binding(ID) {
            HotkeyBinding::Active { .. } => Ok(Box::new(Held { _hotkeys: hotkeys })),
            HotkeyBinding::Failed { message, .. } => Err(anyhow::anyhow!("{message}")),
            HotkeyBinding::Unassigned => Err(anyhow::anyhow!("Escape was not registered")),
        }
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (escape, on_press);
        Err(Unsupported("a system-wide Escape").into())
    }
}

/// Calls `on_press` on the main thread at each Escape pressed, key repeats aside, in the app in
/// front and in Toolcrab's own windows, without taking the key from them, until the result is
/// dropped. On macOS other apps' presses need the Accessibility permission; without it they go
/// unseen. macOS and Windows. Main thread only.
pub fn watch_escape(on_press: Box<dyn Fn()>) -> Result<Box<dyn HotkeyRegistration>> {
    #[cfg(target_os = "macos")]
    return macos::watch_escape(on_press);

    #[cfg(target_os = "windows")]
    return windows::watches::watch_escape(on_press);

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = on_press;
        Err(Unsupported("watching Escape").into())
    }
}

/// Calls `on_press` on the main thread at each key that goes down, key repeats included, in the
/// app in front and in Toolcrab's own windows, without taking the key from them, until the
/// result is dropped; which key it was is not told. A modifier alone is no key-down, nor, on
/// Windows, a key Toolcrab itself sent. On macOS other apps' keys need the Accessibility
/// permission; without it they go unseen. macOS and Windows. Main thread only.
pub fn watch_key_downs(on_press: Box<dyn Fn()>) -> Result<Box<dyn HotkeyRegistration>> {
    #[cfg(target_os = "macos")]
    return macos::watch_key_downs(on_press);

    #[cfg(target_os = "windows")]
    return windows::watches::watch_key_downs(on_press);

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = on_press;
        Err(Unsupported("watching key presses").into())
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
struct NoHotkeys;

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
impl Hotkeys for NoHotkeys {
    fn status(&self) -> HotkeysStatus {
        HotkeysStatus {
            state: HotkeysState::Unsupported,
            bindings: Vec::new(),
        }
    }

    fn ask_again(&self) {}
}

/// The icon of the running app `pid` as PNG bytes, about `pixels` wide; `None` when the app is gone
/// or has no icon, and always on Windows. Cache it: it takes a few milliseconds.
pub fn app_icon_png(pid: Pid, pixels: u32) -> Option<Vec<u8>> {
    #[cfg(target_os = "macos")]
    return macos::app_icon_png(pid, pixels);

    #[cfg(target_os = "linux")]
    return linux::app_system::app_icon_png(pid, pixels);

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (pid, pixels);
        None
    }
}

/// Of the sizes an icon comes in, the index of the smallest that is at least `wanted`, else of
/// the largest; `None` without sizes.
pub fn best_size(sizes: &[i64], wanted: i64) -> Option<usize> {
    let big_enough = sizes
        .iter()
        .enumerate()
        .filter(|(_, size)| **size >= wanted)
        .min_by_key(|(_, size)| **size)
        .map(|(index, _)| index);
    big_enough.or_else(|| {
        sizes
            .iter()
            .enumerate()
            .max_by_key(|(_, size)| **size)
            .map(|(index, _)| index)
    })
}

/// An installed app found by its [`AppId`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledApp {
    pub name: String,
    /// The icon as PNG; `None` when it has no bitmap.
    pub icon_png: Option<Vec<u8>>,
}

/// The installed app `app` (its name, and its icon about `pixels` wide); `None` when no such
/// app is installed or the OS does not name apps that way. Takes a few milliseconds: call it
/// off the main thread and cache it.
pub fn installed_app(app: &AppId, pixels: u32) -> Option<InstalledApp> {
    #[cfg(target_os = "macos")]
    return macos::installed_app(app.as_bundle()?, pixels);

    #[cfg(target_os = "linux")]
    return linux::app_system::installed_app(app, pixels);

    #[cfg(target_os = "windows")]
    return windows::apps::installed_app(app, pixels);

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = (app, pixels);
        None
    }
}

/// Every app the OS would list for the user, one entry per [`AppId`], in no particular order.
/// Offered where [`Capabilities::app_list`] is, [`Unsupported`] elsewhere. Reads many files: never
/// call it on the UI thread.
pub fn installed_apps() -> Result<Vec<AppListing>> {
    #[cfg(target_os = "macos")]
    return Ok(app_list::tidy(macos::installed_apps()));

    #[cfg(target_os = "linux")]
    return Ok(app_list::tidy(linux::app_list::installed_apps()));

    #[cfg(target_os = "windows")]
    return Ok(app_list::tidy(windows::app_list::installed_apps()?));

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    Err(Unsupported("listing the installed apps").into())
}

/// Starts `app`, or brings it to the front when it runs. An error when it is not installed or the
/// system refused; a start that takes longer than 10 s (5 s on Linux) goes on and counts as
/// started. On Linux without `gio`, an app that fails right after its start counts as started.
/// Offered where [`Capabilities::app_list`] is, [`Unsupported`] elsewhere. Blocks until the system
/// answers: never call it on the UI thread.
pub fn launch_app(app: &AppId) -> Result<()> {
    #[cfg(target_os = "macos")]
    return match app.as_bundle() {
        Some(bundle) => macos::launch_app(bundle),
        None => anyhow::bail!("{app} is not a macOS app"),
    };

    #[cfg(target_os = "linux")]
    return linux::app_list::launch_app(app);

    #[cfg(target_os = "windows")]
    return windows::app_list::launch_app(app);

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = app;
        Err(Unsupported("starting an app").into())
    }
}

/// The running apps with a Dock icon (a taskbar window on Windows) and an [`AppId`], in no
/// particular order.
pub fn running_apps() -> Vec<AppInfo> {
    #[cfg(target_os = "macos")]
    return macos::running_apps();

    #[cfg(target_os = "linux")]
    return linux::app_system::running_apps();

    #[cfg(target_os = "windows")]
    return windows::apps::running_apps();

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    Vec::new()
}

/// Opens `url` with the system, for example a System Settings pane. On macOS it may wait up to two
/// seconds for the system's answer; without one by then the URL counts as opened.
pub fn open_url(url: &str) -> Result<()> {
    #[cfg(target_os = "macos")]
    return macos::open_url(url);

    #[cfg(target_os = "linux")]
    return linux::open_url(url);

    #[cfg(target_os = "windows")]
    return windows::open_url(url);

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = url;
        Err(Unsupported("opening URLs").into())
    }
}

/// Whether this app may send the keys of a paste and of the media keys: Accessibility in Privacy &
/// Security on macOS; on Linux a restore token of the RemoteDesktop portal
/// ([`Permission::NotNeeded`] where pasting is not offered). Cheap enough to call on every redraw.
pub fn accessibility() -> Permission {
    #[cfg(target_os = "macos")]
    return if macos::accessibility_granted() {
        Permission::Granted
    } else {
        Permission::Missing { can_request: true }
    };

    #[cfg(target_os = "linux")]
    return linux::paste::permission();

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    Permission::NotNeeded
}

/// True unless the permission [`accessibility`] reads is missing.
pub fn accessibility_granted() -> bool {
    !accessibility().is_missing()
}

/// Whether the media keys are synthetic key presses that need [`accessibility`] (macOS); elsewhere
/// they need no permission or are not offered ([`Capabilities::media_keys`]).
pub fn media_keys_need_accessibility() -> bool {
    cfg!(target_os = "macos")
}

/// Asks the system for [`accessibility`]: on macOS its prompt, and the Accessibility pane while
/// access is still not granted; on Linux the portal's dialog, shown from the paste thread, after
/// which [`prepare_paste`]'s callback runs if it was granted. Call only on an explicit user action;
/// never blocks. Returns whether access is granted now.
///
/// Decision record: `docs/adr/0012-macos-asking-other-apps.md`.
pub fn request_accessibility() -> bool {
    #[cfg(target_os = "macos")]
    return request_with(
        ACCESSIBILITY_SETTINGS_URL,
        || {
            if macos::request_accessibility() {
                Answer::Granted
            } else {
                Answer::NoPrompt
            }
        },
        open_url,
    );

    #[cfg(target_os = "linux")]
    return linux::paste::request();

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    false
}

/// The microphone permission a recording must have before it opens the microphone: [`microphone`]
/// on macOS, where the system answers for itself; elsewhere [`Permission::NotNeeded`], since
/// Windows' privacy switches may not gate a desktop app and are read only to explain a stream that
/// did not open.
pub fn microphone_gate() -> Permission {
    #[cfg(target_os = "macos")]
    return microphone();

    #[cfg(not(target_os = "macos"))]
    Permission::NotNeeded
}

/// Shows the system's microphone prompt where it can (macOS, while not answered) and never a
/// settings pane: for a start that did not come from a click on a permission control. Returns
/// whether access is granted now.
pub fn prompt_microphone() -> bool {
    #[cfg(target_os = "macos")]
    return macos::request_microphone() == Answer::Granted;

    #[cfg(not(target_os = "macos"))]
    !microphone().is_missing()
}

/// What the system did when a permission was asked for.
#[cfg(any(target_os = "macos", target_os = "windows", test))]
#[cfg_attr(
    all(target_os = "windows", not(test)),
    allow(
        dead_code,
        reason = "Windows shows no prompt, so it never answers `Prompted`"
    )
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Answer {
    Granted,
    /// Its prompt shows now; the answer is read later.
    Prompted,
    /// Not granted and no prompt shows: denied, restricted, the prompt already used, or a
    /// system that does not say.
    NoPrompt,
}

/// The one rule of a permission request: runs `request`, and when it is not granted and no
/// prompt shows, opens `pane` (that permission's settings) with `open`, so a request always
/// leads somewhere. Returns whether access is granted now.
#[cfg(any(target_os = "macos", target_os = "windows", test))]
fn request_with(
    pane: &str,
    request: impl FnOnce() -> Answer,
    open: impl FnOnce(&str) -> Result<()>,
) -> bool {
    let answer = request();
    if answer == Answer::NoPrompt
        && let Err(error) = open(pane)
    {
        log::error!("cannot open the settings at {pane}: {error:#}");
    }
    answer == Answer::Granted
}

/// Whether this app may record from the microphone: Microphone in Privacy & Security on macOS; on
/// Windows [`Permission::Missing`] only while a microphone switch in Privacy & security is off,
/// else [`Permission::NotNeeded`] (Windows asks nothing). Linux asks nothing. Cheap enough to call
/// on every redraw.
pub fn microphone() -> Permission {
    #[cfg(target_os = "macos")]
    return macos::microphone();

    #[cfg(target_os = "windows")]
    return windows::settings::microphone(&windows::audio::microphone_consent());

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    Permission::NotNeeded
}

/// Asks the system for the microphone: on macOS its prompt (once per process and only while the
/// user has not answered), else the Microphone pane; on Windows the microphone privacy page while a
/// switch is off. The answer to a prompt is read by a later [`microphone`]. Call only on an
/// explicit user action; never blocks. Returns whether access is granted now; where [`microphone`]
/// is not missing it opens nothing and returns true.
pub fn request_microphone() -> bool {
    #[cfg(target_os = "macos")]
    return request_with(MICROPHONE_SETTINGS_URL, macos::request_microphone, open_url);

    #[cfg(target_os = "windows")]
    return request_with(
        windows::settings::MICROPHONE_PAGE,
        || {
            if microphone().is_missing() {
                Answer::NoPrompt
            } else {
                Answer::Granted
            }
        },
        open_url,
    );

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    true
}

/// Receives whether system notifications are allowed and, when the system gave one, why not.
pub type NotificationAnswer = Box<dyn FnOnce(bool, Option<String>) + Send>;

/// Asks for the permission to post system notifications and gives `answer` whether they are
/// allowed, on any thread: on macOS at once once the user has answered, else after the
/// system's prompt (shown once). Elsewhere there is nothing to ask: true at once.
pub fn request_notifications(answer: NotificationAnswer) {
    #[cfg(target_os = "macos")]
    macos::request_notifications(answer);

    #[cfg(not(target_os = "macos"))]
    answer(true, None);
}

/// Whether this app may post system notifications: on macOS Notifications in System Settings as
/// last read (each call starts a fresh read, since the system answers later),
/// [`Permission::NotNeeded`] outside an app bundle and before the first answer. Elsewhere
/// [`Permission::NotNeeded`]. Cheap enough for each redraw.
pub fn notifications() -> Permission {
    #[cfg(target_os = "macos")]
    return macos::notifications();

    #[cfg(not(target_os = "macos"))]
    Permission::NotNeeded
}

/// [`notifications`], waiting up to `timeout` for the system's first answer: for a one-shot command
/// such as `toolcrab doctor`.
pub fn notifications_within(timeout: Duration) -> Permission {
    #[cfg(target_os = "macos")]
    return macos::notifications_within(timeout);

    #[cfg(not(target_os = "macos"))]
    {
        let _ = timeout;
        Permission::NotNeeded
    }
}

/// Asks for [`notifications`] from a button: the system's prompt while the user has not answered,
/// else the Notifications pane. Returns whether they are allowed now.
pub fn request_notification_permission() -> bool {
    #[cfg(target_os = "macos")]
    return request_with(
        NOTIFICATIONS_SETTINGS_URL,
        || match notifications() {
            Permission::Missing { can_request: true } => {
                request_notifications(Box::new(|_, _| {}));
                Answer::Prompted
            }
            Permission::Missing { can_request: false } => Answer::NoPrompt,
            _ => Answer::Granted,
        },
        open_url,
    );

    #[cfg(not(target_os = "macos"))]
    true
}

/// Seconds east of UTC of local time at `unix_secs`: from the system's time zone rules on macOS
/// and Linux; on Windows the offset of now, whatever `unix_secs`. 0 where unknown. Cheap enough
/// to call for every row of a list.
pub fn utc_offset(unix_secs: i64) -> i32 {
    #[cfg(unix)]
    return unix::utc_offset(unix_secs);

    #[cfg(target_os = "windows")]
    {
        let _ = unix_secs;
        windows::utc_offset_now()
    }

    #[cfg(not(any(unix, target_os = "windows")))]
    {
        let _ = unix_secs;
        0
    }
}

/// The app in front now: on macOS the active app; on Windows the app of the foreground window
/// (`None` for Toolcrab itself); on Linux the app of X11's active window in an X11 session.
/// `None` when unknown, and always on Wayland, which tells no client what is in front. Not for
/// the main thread on Linux (it connects to the X server).
pub fn frontmost_app() -> Option<AppId> {
    #[cfg(target_os = "macos")]
    return macos::frontmost_app();

    #[cfg(target_os = "windows")]
    return windows::apps::frontmost_app();

    #[cfg(target_os = "linux")]
    return linux::frontmost_app();

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    None
}

/// Keeps what pasting needs (on Linux the paste thread, for the app `app_id`, which starts at the
/// first paste, Enter or permission request while pasting is offered); `on_permission_change` then
/// runs, on any thread, whenever [`accessibility`] changed without a redraw seeing it (a grant or a
/// refusal at the portal). macOS reads its permission live and needs nothing. On Linux it also
/// keeps `app_id` for the other portal calls (keep awake, the colour picker). Main thread, once at
/// start.
pub fn prepare_paste(app_id: &str, on_permission_change: Box<dyn Fn() + Send>) {
    #[cfg(target_os = "linux")]
    linux::portal::remember_app_id(app_id);
    #[cfg(target_os = "linux")]
    linux::paste::prepare(app_id, on_permission_change);

    #[cfg(not(target_os = "linux"))]
    let _ = (app_id, on_permission_change);
}

/// The text caret of the focused app with the frame of its text element when the app gives one, in
/// the global points of [`displays`]; `None` when the caret is unknown: no focused text, an app
/// that does not tell (many draw their own caret), no Accessibility permission (macOS) or a rect
/// that cannot be a caret ([`caret_known`]). Asks the focused app, which may answer slowly: not for
/// the main thread. Offered where [`Capabilities::caret_position`] is.
pub fn caret() -> Option<Caret> {
    #[cfg(target_os = "macos")]
    let caret = macos::caret();

    #[cfg(target_os = "windows")]
    let caret = windows::caret::caret();

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let caret = None;

    caret.filter(|caret: &Caret| caret_known(caret.caret))
}

/// The rect of the front app's current text selection on screen, in the global points of
/// [`displays`] that [`caret`] and [`set_panel_frame`] use, as the app reports it (all the selected
/// lines): of the focused element, else of the element at `at` (where the selecting button went up,
/// [`SelectionEnd::at`]) or one of its parents. `None` when none gives a finite rect with an area,
/// without the Accessibility permission (macOS), where [`Capabilities::selection_copy`] is not
/// usable (Windows), and always elsewhere. Asks the apps, which may answer slowly: not for the main
/// thread.
pub fn selection_bounds(at: Option<(f64, f64)>) -> Option<ScreenRect> {
    #[cfg(target_os = "macos")]
    let rect = macos::selection_bounds(at);

    #[cfg(target_os = "windows")]
    let rect = windows::selection::selection_bounds(at);

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let rect = {
        let _ = at;
        None
    };

    rect.filter(|rect: &ScreenRect| geometry::solid(*rect))
}

/// Whether [`caret`] needs [`accessibility`] (macOS); elsewhere it needs no permission or is not
/// offered ([`Capabilities::caret_position`]).
pub fn caret_needs_accessibility() -> bool {
    cfg!(target_os = "macos")
}

/// Tells [`this_app_is_active`] that this app's window `window` (an id unique among its open
/// windows) gained the focus, or lost it or closed (`active` false). Read only on native Wayland,
/// which does not tell which app's window is in front. Any thread.
pub fn note_window_focus(window: u64, active: bool) {
    own_windows::note(window, active);
}

/// True when Toolcrab itself is the active app (for example its settings window is in front).
pub fn this_app_is_active() -> bool {
    #[cfg(target_os = "macos")]
    return macos::this_app_is_active();

    #[cfg(target_os = "linux")]
    return linux::paste::this_app_is_active();

    #[cfg(target_os = "windows")]
    return windows::paste::this_app_is_active();

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    false
}

/// How long to wait after a Toolcrab surface gives up keyboard focus (or after the text is put on
/// the pasteboard) before [`paste_into_frontmost`]: the window server needs a moment to give focus
/// back to the active app, or the keys would reach no one.
pub const PASTE_DELAY: Duration = Duration::from_millis(80);

/// Sends the paste shortcut (⌘V, Ctrl+V) to the app that has keyboard focus. Needs
/// [`accessibility_granted`]; without it the keys are dropped (macOS) or not sent (Linux). On Linux
/// it only queues the paste for the paste thread and returns; on Windows it first releases the
/// modifiers still held, and sends nothing ([`PasteIntoElevated`]) to an app that runs as
/// administrator. Any thread.
pub fn paste_into_frontmost() -> Result<()> {
    #[cfg(target_os = "macos")]
    return macos::paste_into_frontmost();

    #[cfg(target_os = "linux")]
    return linux::paste::paste();

    #[cfg(target_os = "windows")]
    return windows::paste::paste_into_frontmost();

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    Err(Unsupported("pasting").into())
}

/// Told whether keys sent to the focused app went out ([`paste_into_frontmost_then`]).
pub type KeysDone = Box<dyn FnOnce(Result<()>) + Send>;

/// [`paste_into_frontmost`], with `done` told whether the keys went out: before this returns where
/// they are sent at once (macOS, Windows); on Linux by the paste thread once it tried them, or
/// never should that thread stop. Any thread.
pub fn paste_into_frontmost_then(done: KeysDone) {
    #[cfg(target_os = "linux")]
    linux::paste::paste_then(done);

    #[cfg(not(target_os = "linux"))]
    done(paste_into_frontmost());
}

/// [`press_enter`], with `done` told as [`paste_into_frontmost_then`] tells it. Any thread.
pub fn press_enter_then(done: KeysDone) {
    #[cfg(target_os = "linux")]
    linux::paste::enter_then(done);

    #[cfg(not(target_os = "linux"))]
    done(press_enter());
}

/// Sends Enter alone (no modifier, those still held released first on Windows) to the app that has
/// keyboard focus, as [`paste_into_frontmost`] sends the paste keys: the same permission, the same
/// offer ([`Capabilities::synthetic_paste`]); on Linux queued for the paste thread. Any thread.
pub fn press_enter() -> Result<()> {
    #[cfg(target_os = "macos")]
    return macos::press_enter();

    #[cfg(target_os = "linux")]
    return linux::paste::enter();

    #[cfg(target_os = "windows")]
    return windows::paste::press_enter();

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    Err(Unsupported("pressing Enter").into())
}

/// Asks the system to bring `app` to the front: the app with its windows (macOS), its topmost
/// window (Windows, X11). Granted while Toolcrab is the active app; it may land a moment later, so
/// [`frontmost_app`] tells when it did. An error when `app` is not running or has no window, or the
/// system refused at once. Offered where [`Capabilities::app_activation`] is; needs no permission.
/// Not for the main thread on Linux (it connects to the X server).
pub fn activate_app(app: &AppId) -> Result<()> {
    #[cfg(target_os = "macos")]
    return match app.as_bundle() {
        Some(bundle) => macos::activate_app(bundle),
        None => anyhow::bail!("{app} is not a macOS app"),
    };

    #[cfg(target_os = "windows")]
    return windows::apps::activate_app(app);

    #[cfg(target_os = "linux")]
    return linux::activate_app(app);

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = app;
        Err(Unsupported("bringing another app to the front").into())
    }
}

/// The system output mute of the default output device now; [`ControlState::Absent`] too where
/// Toolcrab has no audio ([`Capabilities::per_app_volume`]). Talks to the audio server: not for
/// the main thread.
pub fn output_mute() -> ControlState<bool> {
    #[cfg(target_os = "macos")]
    return macos::current_mute(macos::MuteSide::Output);

    #[cfg(target_os = "linux")]
    return linux::audio::system::output_mute();

    #[cfg(target_os = "windows")]
    return windows::audio::current_mute(AudioSide::Output);

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    ControlState::Absent
}

/// Whether the default output is a Bluetooth headset whose own microphone records
/// ([`one_bluetooth_headset`]), so it plays in its call mode. `input`: the recording's device as
/// its unique id (macOS: cpal's device id is the Core Audio UID); `None`: the default input. Linux
/// reads the default source and sink by name and ignores `input` (cpal's ALSA ids are no sound
/// server names); Windows is always `false`. `false` too when nothing can be read. Talks to the
/// audio server: not for the main thread.
pub fn headset_call_mode(input: Option<&str>) -> bool {
    #[cfg(target_os = "macos")]
    return macos::headset_call_mode(input);

    #[cfg(target_os = "linux")]
    {
        let _ = input;
        linux::audio::system::headset_call_mode()
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = input;
        false
    }
}

/// The size of a display notch (camera housing) in points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NotchSize {
    pub width: f64,
    pub height: f64,
}

/// The top of the primary screen (the one with the menu bar).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TopOfScreen {
    /// The whole screen, top-left coordinates.
    pub screen: ScreenRect,
    pub menu_bar_height: f64,
    /// `None` on a screen without a notch.
    pub notch: Option<NotchSize>,
    /// The x (top-left coordinates) the island centres on where it is not the screen's centre:
    /// the middle of the work area's span, which a dock at a side moves. `None`: the screen's.
    pub centre_x: Option<f64>,
    /// The island's closed place lies over what other programs draw there (a desktop panel's
    /// clock, windows, the menu and status icons of a Mac screen without a notch), so a closed
    /// shape would hide it; false over a notch.
    pub over_foreign_content: bool,
}

/// Every display, the primary one (with the menu bar) first, in the logical points GPUI places
/// windows in. Main thread only; empty where the backend cannot tell (Wayland).
pub fn displays() -> Vec<Display> {
    #[cfg(target_os = "macos")]
    return macos::displays();

    #[cfg(target_os = "linux")]
    return linux::displays();

    #[cfg(target_os = "windows")]
    return windows::screens::displays_from(&windows::monitors::monitors());

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    Vec::new()
}

/// Where the pointer is now, in the global points of [`displays`], for a window to open on its
/// display. `None` in a Wayland session, whose X server knows the pointer only over X windows, and
/// on Windows, where GPUI opens no window on a display other than the primary one. Main thread
/// only.
pub fn pointer_position() -> Option<(f64, f64)> {
    #[cfg(target_os = "macos")]
    return macos::pointer_position();

    #[cfg(target_os = "linux")]
    return linux::pointer_position();

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    None
}

/// How the window of a panel opened from the tray (the popover) is created on this backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelWindow {
    /// A pop-up window, which the system keeps above others and focuses as it is created.
    PopUp,
    /// An ordinary managed window, which [`finish_panel`] makes a panel.
    Managed,
}

/// The kind of window a panel is created as here ([`PanelWindow`]).
pub fn panel_window() -> PanelWindow {
    #[cfg(target_os = "linux")]
    return linux::panel_window();

    #[cfg(not(target_os = "linux"))]
    PanelWindow::PopUp
}

/// Whether the system draws a shadow and hairline around a panel window; where it does not, the
/// panel draws its own edge so it stays apart from a same-coloured window behind it.
pub const SYSTEM_FRAMES_PANELS: bool = cfg!(target_os = "macos");

/// How long a panel may be without keyboard focus before it counts as lost: X11 reports a
/// focus-out for a passing keyboard grab, and focus comes back right after; on Windows pressing
/// the tray icon takes focus before its click arrives. Zero: at once.
pub fn focus_loss_grace() -> std::time::Duration {
    #[cfg(target_os = "linux")]
    return linux::focus_loss_grace_for(linux::panel_window());

    #[cfg(target_os = "windows")]
    return windows::FOCUS_LOSS_GRACE;

    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    std::time::Duration::ZERO
}

/// Finishes a panel window just created as [`panel_window`] says: at `frame` (global points),
/// without decorations, above other windows, out of the taskbar, with keyboard focus. On Windows it
/// only makes the pop-up the foreground window. Does nothing where the pop-up window is all that is
/// needed. Main thread only.
pub fn finish_panel(
    window: &dyn raw_window_handle::HasWindowHandle,
    frame: ScreenRect,
) -> Result<()> {
    #[cfg(target_os = "linux")]
    return linux::finish_panel(window, frame);

    #[cfg(target_os = "windows")]
    {
        let _ = frame;
        windows::shell::finish_panel(window)
    }

    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        let _ = (window, frame);
        Ok(())
    }
}

/// The primary screen's top: frame, menu bar height and notch. Main thread only.
pub fn top_of_screen() -> Option<TopOfScreen> {
    #[cfg(target_os = "macos")]
    return macos::top_of_screen();

    #[cfg(target_os = "linux")]
    return linux::screens::top_from(&linux::displays());

    #[cfg(target_os = "windows")]
    return linux::screens::top_from(&displays());

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    None
}

/// True when the user asked the system to reduce motion (macOS: Accessibility → Display;
/// Windows: animation effects off). Never waits: on Linux a cached value, read again in the
/// background every few seconds.
pub fn reduce_motion() -> bool {
    #[cfg(target_os = "macos")]
    return macos::reduce_motion();

    #[cfg(target_os = "linux")]
    return linux::motion::reduce_motion();

    #[cfg(target_os = "windows")]
    return windows::reduce_motion();

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    false
}

/// What the user asked the system to change about how windows look (macOS: Accessibility →
/// Display).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DisplayNeeds {
    /// Only opaque windows.
    pub reduce_transparency: bool,
    /// macOS turns `reduce_transparency` on with it.
    pub increase_contrast: bool,
}

/// The needs as the system says now; none where this is not read (off macOS).
pub fn display_needs() -> DisplayNeeds {
    #[cfg(target_os = "macos")]
    return macos::display_needs();

    #[cfg(not(target_os = "macos"))]
    DisplayNeeds::default()
}

/// An active watch of [`display_needs`]; dropping it stops it.
pub trait DisplayNeedsWatch {}

/// Calls `on_change` on the main thread when the system's display settings for accessibility may
/// have changed; [`Unsupported`] off macOS. Main thread only.
pub fn watch_display_needs(on_change: Box<dyn Fn() + Send>) -> Result<Box<dyn DisplayNeedsWatch>> {
    #[cfg(target_os = "macos")]
    return macos::watch_display_needs(on_change);

    #[cfg(not(target_os = "macos"))]
    {
        let _ = on_change;
        Err(Unsupported("watching the display settings").into())
    }
}

/// A pointer event anywhere on screen, in top-left screen coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PointerEvent {
    Moved(f64, f64),
    /// A button went down at `at`. `from` is where the pointer was before it: a polled watch
    /// (Windows) knows that only from its previous poll, after which the pointer may have moved
    /// on; elsewhere it is `at`.
    Down {
        at: (f64, f64),
        from: (f64, f64),
    },
    Up(f64, f64),
}

impl PointerEvent {
    /// A press seen where it happened, with no earlier position to tell.
    pub fn down(x: f64, y: f64) -> Self {
        Self::Down {
            at: (x, y),
            from: (x, y),
        }
    }
}

/// Whether `key` is held right now, system-wide, in any app, without a permission.
pub fn modifier_held(key: ModifierKey) -> bool {
    #[cfg(target_os = "macos")]
    return macos::modifier_held(key);

    #[cfg(target_os = "windows")]
    return windows::overlay::modifier_held(key);

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = key;
        false
    }
}

/// Whether [`modifier_held`] can tell `key` where the system reports the pointer everywhere
/// ([`Capability::GlobalPointer`]): Windows never sees Fn, which the keyboard handles itself.
pub fn modifier_readable(key: ModifierKey) -> bool {
    cfg!(not(target_os = "windows")) || key != ModifierKey::Fn
}

/// An active pointer watch; dropping it stops it.
pub trait PointerWatch {}

/// An active screen watch; dropping it stops it.
pub trait ScreenWatch {
    /// Also calls `on_switch`, on the watch's thread, when the user switches to another window
    /// (X11: the window manager rewrites `_NET_CLIENT_LIST_STACKING` or `_NET_ACTIVE_WINDOW`, also
    /// for a restack with the same top window). For sessions without [`Capability::GlobalPointer`],
    /// whose clicks outside say nothing; [`Unsupported`] where the watch cannot tell.
    fn watch_window_switches(&mut self, on_switch: Box<dyn Fn() + Send>) -> Result<()> {
        let _ = on_switch;
        Err(Unsupported("window switch watching").into())
    }
}

/// Calls `on_event` for pointer moves and presses anywhere on screen, in any app, without a
/// permission: on the main thread (macOS) or on a polling thread (Windows). Main thread only. One
/// [`PointerEvent::Down`] when the first button goes down and one [`PointerEvent::Up`] once none is
/// held, also when the system kept the release from the watch (it then comes with the next move).
pub fn watch_pointer(on_event: Box<dyn Fn(PointerEvent) + Send>) -> Result<Box<dyn PointerWatch>> {
    #[cfg(target_os = "macos")]
    return macos::watch_pointer(on_event);

    #[cfg(target_os = "windows")]
    return windows::overlay::watch_pointer(on_event);

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = on_event;
        Err(Unsupported("pointer watching").into())
    }
}

/// An active app-activation watch; dropping it stops it.
pub trait ActivationWatch {}

/// Calls `on_activate` on the main thread each time an app other than Toolcrab becomes the active
/// app, as the system announces it (macOS; Windows: a window of it comes to the front, the shell's
/// passing Alt+Tab and Win+Tab windows aside); [`Unsupported`] elsewhere. Main thread only.
pub fn watch_activations(on_activate: Box<dyn Fn() + Send>) -> Result<Box<dyn ActivationWatch>> {
    #[cfg(target_os = "macos")]
    return Ok(macos::watch_activations(on_activate));

    #[cfg(target_os = "windows")]
    return windows::watches::watch_activations(on_activate);

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = on_activate;
        Err(Unsupported("app activation watching").into())
    }
}

/// Whether selected text can be edited where it is selected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Editability {
    /// A text field: an input, an editor, a document being edited.
    Editable,
    /// Text that cannot be edited: a web page, a message, a read-only document.
    ReadOnly,
    /// The system does not tell; treated as a text field.
    Unknown,
}

impl Editability {
    /// Whether the place takes text, as a text field does: `Editable` or `Unknown`.
    pub fn takes_text(self) -> bool {
        self != Self::ReadOnly
    }
}

/// The user finished a selection gesture in some app ([`SelectionSource::watch`]).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct SelectionEnd {
    /// Where the mouse button went up, in global screen points (top-left origin, y down): a
    /// guess from the mouse, which may only re-read an older selection (a scrollbar drag).
    /// `None`: the system itself told of a new selection, never an old one.
    pub at: Option<(f64, f64)>,
    /// Where the button went down, in the same points; `None` where the mouse is not watched.
    pub from: Option<(f64, f64)>,
    /// What the window under the press did during the gesture ([`select_gesture::press_window`]).
    pub window: PressWindow,
    /// What the button did to make the selection.
    pub kind: GestureKind,
}

/// What the left button did to end a selection gesture ([`SelectGesture`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GestureKind {
    /// Not told: the mouse is not watched, or the system told the selection itself.
    #[default]
    Unknown,
    /// One press dragged at least [`DRAG_MIN`], without Shift.
    Drag,
    /// A double or triple click (dragged after or not) or a Shift-click: a newer click of the
    /// same chain may still follow.
    Other,
    /// A plain click: one press and release with no drag and no Shift; it may have selected a
    /// whole field.
    Click,
}

/// The fewest characters (without the surrounding whitespace) a copied selection has.
pub const MIN_CHARS: usize = 2;

/// Whether `text` has fewer than [`MIN_CHARS`] characters without the surrounding whitespace.
pub fn too_short(text: &str) -> bool {
    text.trim().chars().nth(MIN_CHARS - 1).is_none()
}

/// Where a selection gesture's press landed and whether a window moved under it
/// ([`select_gesture::press_window`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PressWindow {
    /// The system tells no windows, or the press was in none.
    #[default]
    Unknown,
    /// Below the title bar of the window it was in, which kept its frame.
    Content,
    /// In the top [`select_gesture::TITLE_BAR`] points of the window it was in.
    TitleBar,
    /// A window at the press point (or just outside its edge) moved or changed size before the
    /// release: a window drag or resize, not a selection.
    Moved,
}

/// An app window on screen, as the window server tells it (no permission, no app asked).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowFrame {
    /// The system's window number, stable while the window lives.
    pub id: u32,
    pub frame: ScreenRect,
    /// It covers a whole display with no title bar, as a full-screen app or video does (a
    /// maximised window keeps its title bar). The OS layer tells it; where it does not (macOS),
    /// false.
    pub full_screen: bool,
}

/// What a selection watch reports ([`SelectionSource::watch`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SelectionGesture {
    /// A selection gesture finished.
    Selected(SelectionEnd),
    /// A plain left click: a press and release with no drag and no Shift (the first click of a
    /// double click included). Its end has both points, the [`select_gesture::press_window`]
    /// verdict and kind [`GestureKind::Click`]; it is due at the release. Where the system tells
    /// selections itself, never.
    Click(SelectionEnd),
}

/// Text selected in another app ([`SelectionSource::read`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectionRead {
    /// As the app gives it, untrimmed; never empty.
    pub text: String,
    /// The app the text is selected in; `None` when unknown.
    pub app: Option<AppId>,
    pub editability: Editability,
    /// The page blocks `text` spans, in order, as the app's accessibility tells them; empty when
    /// the source tells no structure. When not empty: ends strictly ascending, each on a char
    /// boundary of `text`, the last one `text.len()`.
    pub blocks: Vec<TextBlock>,
}

/// One block of a selection's text ([`SelectionRead::blocks`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextBlock {
    /// Byte offset into [`SelectionRead::text`] where the block ends. Its text runs from the
    /// previous block's end (0 for the first) to here, the whitespace before the next block
    /// included.
    pub end: usize,
    pub kind: BlockKind,
    /// Bytes at the block's start that are the list marker the app reports as its own element
    /// ("• ", "1. ", its space included), checked to be what the text starts with. 0 when the
    /// app reports none, when the selection starts past it, and for every kind but
    /// [`BlockKind::ListItem`]. Never past the block's end; always on a char boundary.
    pub marker: usize,
}

/// What a block of a page is, as the app's accessibility reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockKind {
    /// Anything not told to be one of the others.
    Text,
    Heading,
    /// An item of a list; the marker the app gives as text stays in its text
    /// ([`TextBlock::marker`]).
    ListItem,
}

/// What [`SelectionSource::read`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selected {
    /// The selected text, read.
    Text(SelectionRead),
    /// No text could be read, yet the app in front offers its own Copy now (macOS: its menu item
    /// with the key equivalent Command-C is enabled); [`SelectionSource::press_copy`].
    CanCopy(CopyOffer),
}

/// What [`SelectionSource::read_click`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClickRead {
    /// The click left the whole value of the text field it landed in selected; no blocks.
    Selected(SelectionRead),
    /// It landed in a single-line text field that holds text and shows no selection yet: the
    /// app may select all of it a moment later, so the caller may ask once more after a short
    /// wait.
    Soon,
    /// Anything else.
    Nothing,
}

/// The app in front offers its own Copy ([`Selected::CanCopy`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyOffer {
    /// The app; `None` when unknown.
    pub app: Option<AppId>,
    /// Its process: [`SelectionSource::press_copy`] presses only while it is still in front.
    pub pid: Pid,
    /// The app's focused element.
    pub focus: CopyFocus,
}

/// The focused element of an app that offers its Copy ([`CopyOffer::focus`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyFocus {
    /// The app tells no focused element of its own.
    None,
    /// An element that edits no text: a list, a group, a web page.
    Other,
    /// The window itself, which tells nothing of what in it holds the focus (an app that
    /// draws its own content, as Zed does).
    Window,
    /// A text field that tells nothing is selected in it.
    EmptyField,
    /// A text field whose selection is not empty or cannot be read.
    Field,
}

/// An active selection watch; dropping it stops it.
pub trait SelectionWatch {}

/// Keeps other apps' selections readable ([`SelectionSource::hold`]); dropping it lets go.
pub trait SelectionHold {}

impl SelectionHold for () {}

/// Text selections in other apps, for copy on select: when the user finished one and what it holds.
/// Never sends a key press; on macOS [`SelectionSource::press_copy`] presses another app's own Copy
/// menu item through Accessibility. Offered where [`Capabilities::selection_copy`] is.
///
/// macOS changes other apps while a watch or a hold is alive in the process, once per process:
/// an app gets an app-wide switch that builds its Accessibility tree when it comes to the front
/// (or is in front when the watch or hold starts), a Chromium browser always and any other app
/// when it tells no focused element, and again at a read that finds no focused element. A
/// Chromium browser gets `AXEnhancedUserInterface`, any other app `AXManualAccessibility`
/// (Electron). A switch that was already on is left alone; those it switched on are switched
/// off when the last watch or hold stops.
pub trait SelectionSource: Send + Sync {
    /// Calls `on_gesture`, on a thread of the watch's own, after each finished selection gesture (a
    /// drag, a double or triple click, a Shift-click: [`SelectGesture`]; X11: a new PRIMARY
    /// selection) once the app had time to update it, and after each plain click. An end need not
    /// have text behind it. Main thread only.
    fn watch(
        &self,
        on_gesture: Box<dyn Fn(SelectionGesture) + Send>,
    ) -> Result<Box<dyn SelectionWatch>>;

    /// Keeps selections readable by [`Self::read`] while the hold lives, as a watch does, without
    /// watching any gesture (macOS: the tree switches above, apps coming to the front followed
    /// through the main run loop). Elsewhere nothing is needed (the default).
    fn hold(&self) -> Box<dyn SelectionHold> {
        Box::new(())
    }

    /// The text selected now, looked up from `end` (the focused element, else the one at `end.at`
    /// and its parents; macOS: its selected text, else the string of its selected range or text
    /// markers; Windows: its text pattern's selection); else, on macOS only, [`Selected::CanCopy`]
    /// when the app in front, where `end` lies, is not Toolcrab and has its own Copy enabled,
    /// unless the gesture worked a control there (a scrollbar, a button, a row). `Ok(None)` when
    /// nothing is selected or the text is in a password field (Windows: also where an element does
    /// not tell whether it is one), which is never read nor copied; an error without the permission
    /// it needs (macOS: [`accessibility`]). On macOS `Ok(None)` also after a drag, with no text
    /// cursor at its press, that left the selection as it was: the app told the same one at the
    /// drag's first event and after the drag. Asks the app, which may hang: blocks up to about half
    /// a second, never on the main thread.
    fn read(&self, end: SelectionEnd) -> Result<Option<Selected>>;

    /// Whether the plain click `end` (both points known) left the whole value of the text field it
    /// landed in selected: asks only the focused element, a text field whose frame holds the press
    /// and the release. Never offers the app's Copy, never switches an app's Accessibility tree on,
    /// never retries nor waits; a password field is never read. An error without the permission it
    /// needs (macOS: [`accessibility`]). Asks the app, which may hang: blocks up to about half a
    /// second, never on the main thread. Off macOS and Windows always [`ClickRead::Nothing`] (the
    /// default).
    fn read_click(&self, end: SelectionEnd) -> Result<ClickRead> {
        let _ = end;
        Ok(ClickRead::Nothing)
    }

    /// Whether the gesture `end` was pressed in the text field that has the focus now (macOS:
    /// the focused element is no password field, has a text field role and its frame holds
    /// `end.from`; Windows: an edit control or an editable document); `false` where unknown,
    /// without the permission or on any failed call. Asks the app, which may hang: never on the
    /// main thread. Off macOS and Windows always `false` (the default).
    fn pressed_in_field(&self, end: SelectionEnd) -> bool {
        let _ = end;
        false
    }

    /// Presses the Copy of `offer`'s app, so the app itself copies its selection to the
    /// clipboard (macOS: `AXPress` on its menu item; no key event is sent); whether it was
    /// pressed: never when that app left the front meanwhile. The copy may land a moment later.
    /// Never on the main thread. Elsewhere never pressed (the default).
    fn press_copy(&self, offer: &CopyOffer) -> Result<bool> {
        let _ = offer;
        Ok(false)
    }

    /// Whether the key that copies (macOS: Command; Windows: Ctrl) is held right now, so a
    /// clipboard change seen now is more likely the user's own copy than a pressed Copy's.
    /// False where unknown (the default).
    fn copy_key_held(&self) -> bool {
        false
    }

    /// The process of the app in front now; `None` when unknown (the default).
    fn front(&self) -> Option<Pid> {
        None
    }

    /// The app in front and how long ago this source set about switching its tree on (see
    /// above; Windows: first asked it, while its reads found nothing), while it
    /// may still be being built; `None` otherwise (the default).
    fn warming(&self) -> Option<(Pid, Duration)> {
        None
    }
}

/// At quit, after every selection watch and hold stopped: waits up to `within` for what they still
/// undo in other apps (macOS: the Accessibility tree flags), so it is done before the process ends.
/// Elsewhere nothing is left: UI Automation (Windows) changes nothing in the apps it reads. A
/// stopped watch's gesture thread is not waited for: it changes nothing in other apps.
pub fn finish_selection_work(within: Duration) {
    #[cfg(target_os = "macos")]
    macos::finish_tree_work(within);
    #[cfg(not(target_os = "macos"))]
    let _ = within;
}

/// This system's selections; [`Unsupported`] where [`Capabilities::selection_copy`] is absent.
pub fn system_selection() -> Result<Box<dyn SelectionSource>> {
    #[cfg(target_os = "macos")]
    return Ok(Box::new(macos::MacSelection::default()));

    #[cfg(target_os = "windows")]
    if capabilities().selection_copy.usable() {
        return Ok(Box::new(windows::selection::WindowsSelection));
    }

    #[cfg(not(target_os = "macos"))]
    Err(Unsupported("reading the selection in other apps").into())
}

/// Whether [`SelectionSource::read`] needs [`accessibility`] (macOS); elsewhere it needs no
/// permission or is not offered.
pub fn selection_needs_accessibility() -> bool {
    cfg!(target_os = "macos")
}

/// Whether [`SelectionRead::editability`] can be other than [`Editability::Unknown`] (macOS,
/// Windows); elsewhere no selection is read.
pub fn selection_tells_editability() -> bool {
    cfg!(any(target_os = "macos", target_os = "windows"))
}

/// A `SelectionSource` a test drives: `end` and `click` reach the live watch, `read` answers what
/// `select` set, `read_click` what `select_on_click` set and `pressed_in_field` what
/// `press_in_field` set, each logging the end it was asked with. Clones share one state.
#[cfg(any(test, feature = "test-support"))]
#[derive(Clone, Default)]
pub struct FakeSelection(std::sync::Arc<std::sync::Mutex<FakeSelectionState>>);

#[cfg(any(test, feature = "test-support"))]
type OnSelectionEnd = std::sync::Arc<std::sync::Mutex<Box<dyn Fn(SelectionGesture) + Send>>>;

#[cfg(any(test, feature = "test-support"))]
#[derive(Default)]
struct FakeSelectionState {
    watch: Option<OnSelectionEnd>,
    selected: Option<Selected>,
    reads: Vec<SelectionEnd>,
    clicked: Option<ClickRead>,
    click_reads: Vec<SelectionEnd>,
    in_field: bool,
    field_asks: Vec<SelectionEnd>,
    on_press: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
    presses: usize,
    copy_key: bool,
    front: Option<Pid>,
}

#[cfg(any(test, feature = "test-support"))]
impl FakeSelection {
    /// What `read` answers from now on.
    pub fn select(&self, selected: Option<SelectionRead>) {
        self.0.lock().unwrap().selected = selected.map(Selected::Text);
    }

    /// `read` answers `CanCopy(offer)` from now on; `press_copy` presses (`true`) and calls
    /// `on_press`, the app's copy, unlocked.
    pub fn offer_copy(&self, offer: CopyOffer, on_press: impl Fn() + Send + Sync + 'static) {
        let mut state = self.0.lock().unwrap();
        state.selected = Some(Selected::CanCopy(offer));
        state.on_press = Some(std::sync::Arc::new(on_press));
    }

    /// How many times `press_copy` pressed.
    pub fn presses(&self) -> usize {
        self.0.lock().unwrap().presses
    }

    /// What `copy_key_held` answers from now on.
    pub fn hold_copy_key(&self, held: bool) {
        self.0.lock().unwrap().copy_key = held;
    }

    /// What `front` answers from now on.
    pub fn bring_to_front(&self, front: Option<Pid>) {
        self.0.lock().unwrap().front = front;
    }

    /// Ends a gesture: reports `Selected(end)` to the live watch, if there is one (`true`).
    pub fn end(&self, end: SelectionEnd) -> bool {
        self.report(SelectionGesture::Selected(end))
    }

    /// Reports a plain `Click` with a default end of kind `Click` to the live watch, if there is
    /// one (`true`).
    pub fn click(&self) -> bool {
        self.click_at(SelectionEnd {
            kind: GestureKind::Click,
            ..SelectionEnd::default()
        })
    }

    /// Reports `Click(end)` to the live watch, if there is one (`true`).
    pub fn click_at(&self, end: SelectionEnd) -> bool {
        self.report(SelectionGesture::Click(end))
    }

    fn report(&self, gesture: SelectionGesture) -> bool {
        // Called unlocked, so the callback may read.
        let watch = self.0.lock().unwrap().watch.clone();
        watch
            .map(|on_gesture| (on_gesture.lock().unwrap())(gesture))
            .is_some()
    }

    /// The ends `read` was asked with, oldest first.
    pub fn reads(&self) -> Vec<SelectionEnd> {
        self.0.lock().unwrap().reads.clone()
    }

    /// What `read_click` answers from now on (`Nothing` until set).
    pub fn select_on_click(&self, clicked: ClickRead) {
        self.0.lock().unwrap().clicked = Some(clicked);
    }

    /// The ends `read_click` was asked with, oldest first.
    pub fn click_reads(&self) -> Vec<SelectionEnd> {
        self.0.lock().unwrap().click_reads.clone()
    }

    /// What `pressed_in_field` answers from now on (`false` until set).
    pub fn press_in_field(&self, inside: bool) {
        self.0.lock().unwrap().in_field = inside;
    }

    /// The ends `pressed_in_field` was asked with, oldest first.
    pub fn field_asks(&self) -> Vec<SelectionEnd> {
        self.0.lock().unwrap().field_asks.clone()
    }
}

#[cfg(any(test, feature = "test-support"))]
struct FakeSelectionWatch(FakeSelection, OnSelectionEnd);

#[cfg(any(test, feature = "test-support"))]
impl SelectionWatch for FakeSelectionWatch {}

#[cfg(any(test, feature = "test-support"))]
impl Drop for FakeSelectionWatch {
    fn drop(&mut self) {
        let mut state = self.0.0.lock().unwrap();
        if state
            .watch
            .as_ref()
            .is_some_and(|live| std::sync::Arc::ptr_eq(live, &self.1))
        {
            state.watch = None;
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
impl SelectionSource for FakeSelection {
    /// Replaces an earlier watch.
    fn watch(
        &self,
        on_gesture: Box<dyn Fn(SelectionGesture) + Send>,
    ) -> Result<Box<dyn SelectionWatch>> {
        let on_gesture: OnSelectionEnd = std::sync::Arc::new(std::sync::Mutex::new(on_gesture));
        self.0.lock().unwrap().watch = Some(on_gesture.clone());
        Ok(Box::new(FakeSelectionWatch(self.clone(), on_gesture)))
    }

    fn read(&self, end: SelectionEnd) -> Result<Option<Selected>> {
        let mut state = self.0.lock().unwrap();
        state.reads.push(end);
        Ok(state.selected.clone())
    }

    fn read_click(&self, end: SelectionEnd) -> Result<ClickRead> {
        let mut state = self.0.lock().unwrap();
        state.click_reads.push(end);
        Ok(state.clicked.clone().unwrap_or(ClickRead::Nothing))
    }

    fn pressed_in_field(&self, end: SelectionEnd) -> bool {
        let mut state = self.0.lock().unwrap();
        state.field_asks.push(end);
        state.in_field
    }

    fn press_copy(&self, _offer: &CopyOffer) -> Result<bool> {
        let on_press = {
            let mut state = self.0.lock().unwrap();
            state.presses += 1;
            state.on_press.clone()
        };
        if let Some(on_press) = on_press {
            on_press();
        }
        Ok(true)
    }

    fn copy_key_held(&self) -> bool {
        self.0.lock().unwrap().copy_key
    }

    fn front(&self) -> Option<Pid> {
        self.0.lock().unwrap().front
    }
}

/// Calls `on_change` when screens or their resolution change: on the main thread (macOS) or
/// on a watcher thread (X11; Windows, which also notices work area and scale changes and hides
/// the overlay window while a full-screen window covers the primary monitor). Main thread only.
pub fn watch_screens(on_change: Box<dyn Fn() + Send>) -> Result<Box<dyn ScreenWatch>> {
    #[cfg(target_os = "macos")]
    return macos::watch_screens(on_change);

    #[cfg(target_os = "linux")]
    return linux::watch_screens(on_change);

    #[cfg(target_os = "windows")]
    return windows::overlay::watch_screens(on_change);

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = on_change;
        Err(Unsupported("screen watching").into())
    }
}

/// Places an overlay window at `frame` (top-left coordinates) above the status bar and the
/// desktop's panels, on every Space, without a shadow. On macOS the frame is applied on the next
/// run-loop turn, and a window opened hidden is shown then; until GPUI draws the new size, the
/// last frame stays unscaled at the window's top edge. Main thread only.
pub fn set_overlay_frame(
    window: &dyn raw_window_handle::HasWindowHandle,
    frame: ScreenRect,
) -> Result<()> {
    #[cfg(target_os = "macos")]
    return macos::set_window_frame(window, frame);

    #[cfg(target_os = "linux")]
    return linux::set_overlay_frame(window, frame);

    #[cfg(target_os = "windows")]
    return windows::overlay::set_overlay_frame(window, frame);

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = (window, frame);
        Err(Unsupported("overlay windows").into())
    }
}

/// Where a panel window's last picture stays while its frame changes and GPUI has not drawn the new
/// size yet ([`set_panel_frame`]): the corner or edge its content is laid out from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Held {
    /// The middle of the bottom edge.
    #[default]
    BottomCentre,
    BottomLeft,
    TopLeft,
}

/// Places a small always-on-top window at `frame` (top-left coordinates) at the overlay's level and
/// on every Space, which never activates the app and never becomes the key window by a click, so
/// the keyboard stays with the app that had it. Unlike [`set_overlay_frame`] it does not make the
/// window the island overlay. Available where [`Capabilities::overlay_windows`] is usable. On macOS
/// the frame is applied on the next run-loop turn, and a window opened hidden is shown then; until
/// GPUI draws the new size, the last frame stays unscaled at the place `held` names, so content
/// laid out from that place keeps it. Elsewhere `held` is ignored. Main thread only.
pub fn set_panel_frame(
    window: &dyn raw_window_handle::HasWindowHandle,
    frame: ScreenRect,
    held: Held,
) -> Result<()> {
    #[cfg(target_os = "macos")]
    return macos::set_panel_frame(window, frame, held, false);

    #[cfg(not(target_os = "macos"))]
    let _ = held;

    #[cfg(target_os = "linux")]
    return linux::set_overlay_frame(window, frame);

    #[cfg(target_os = "windows")]
    return windows::overlay::set_panel_frame(window, frame);

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = (window, frame);
        Err(Unsupported("overlay windows").into())
    }
}

/// Places a window like [`set_panel_frame`], one level above the other overlay windows on macOS, so
/// it shows in front of them whichever was placed last (a tooltip of a panel). Elsewhere the same
/// as [`set_panel_frame`]. Main thread only.
pub fn set_tip_frame(
    window: &dyn raw_window_handle::HasWindowHandle,
    frame: ScreenRect,
    held: Held,
) -> Result<()> {
    #[cfg(target_os = "macos")]
    return macos::set_panel_frame(window, frame, held, true);

    #[cfg(not(target_os = "macos"))]
    let _ = held;

    #[cfg(target_os = "linux")]
    return linux::set_overlay_frame(window, frame);

    #[cfg(target_os = "windows")]
    return windows::overlay::set_panel_frame(window, frame);

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = (window, frame);
        Err(Unsupported("overlay windows").into())
    }
}

/// The part of a window its system blur shows in ([`set_blur_mask`]).
#[derive(Debug, Clone, PartialEq)]
pub enum BlurMask {
    /// No blur anywhere.
    Hidden,
    /// The whole window with corners of this radius, at any window size.
    Rounded(f64),
    /// Several shapes, drawn over each other, for the window's size now.
    Outlines(Vec<BlurOutline>),
}

/// A closed shape in points from the window's top-left corner.
#[derive(Debug, Clone, PartialEq)]
pub struct BlurOutline {
    pub steps: Vec<BlurStep>,
    /// How strong the blur is in it, 0–1.
    pub alpha: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BlurStep {
    Move((f64, f64)),
    Line((f64, f64)),
    /// A cubic curve with its two control points.
    Curve {
        to: (f64, f64),
        first: (f64, f64),
        second: (f64, f64),
    },
}

/// Cuts the blur under a window with a blurred background to `mask`; a window without one stays as
/// it is. With `changed` false only a blur without a mask, or with one drawn for another window
/// size, gets it. Main thread only; [`Unsupported`] off macOS.
pub fn set_blur_mask(
    window: &dyn raw_window_handle::HasWindowHandle,
    mask: &BlurMask,
    changed: bool,
) -> Result<()> {
    #[cfg(target_os = "macos")]
    return macos::set_blur_mask(window, mask, changed);

    #[cfg(not(target_os = "macos"))]
    {
        let _ = (window, mask, changed);
        Err(Unsupported("cutting the blur to a shape").into())
    }
}

/// A rounded rectangle of glass, in points from the window's top-left corner.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GlassPane {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    /// Of all four corners: the system's glass has one.
    pub radius: f64,
}

/// Whether this system has a glass material for [`set_glass`] (macOS 26 and later).
pub fn glass_available() -> bool {
    #[cfg(target_os = "macos")]
    return macos::glass_available();

    #[cfg(not(target_os = "macos"))]
    false
}

/// Puts `panes` of the system's glass, for a dark theme or a light one, under the window's content
/// and removes those of an earlier call. The window needs a transparent background. Main thread
/// only; [`Unsupported`] where [`glass_available`] is false.
pub fn set_glass(
    window: &dyn raw_window_handle::HasWindowHandle,
    panes: &[GlassPane],
    dark: bool,
) -> Result<()> {
    #[cfg(target_os = "macos")]
    return macos::set_glass(window, panes, dark);

    #[cfg(not(target_os = "macos"))]
    {
        let _ = (window, panes, dark);
        Err(Unsupported("the system's glass").into())
    }
}

/// The overlay window's drawing flags and frame as one line, for debug output.
pub fn overlay_debug(window: &dyn raw_window_handle::HasWindowHandle) -> Result<String> {
    #[cfg(target_os = "macos")]
    return macos::overlay_debug(window);

    #[cfg(target_os = "linux")]
    return linux::overlay_debug(window);

    #[cfg(target_os = "windows")]
    return windows::overlay::overlay_debug(window);

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = window;
        Err(Unsupported("overlay windows").into())
    }
}

/// The part of an overlay window that takes the pointer, in points from the window's
/// top-left corner; `None`: no part, clicks pass through to the apps below. X11 shapes the
/// window's input to `zone`; macOS and Windows cannot shape it, so any zone makes the whole
/// window take the pointer there (the caller gives one only while the pointer is on it).
pub fn set_input_zone(
    window: &dyn raw_window_handle::HasWindowHandle,
    zone: Option<LocalRect>,
) -> Result<()> {
    #[cfg(target_os = "macos")]
    return macos::set_ignores_mouse(window, zone.is_none());

    #[cfg(target_os = "linux")]
    return linux::set_input_zone(window, zone);

    #[cfg(target_os = "windows")]
    return windows::overlay::set_takes_pointer(window, zone.is_some());

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = (window, zone);
        Ok(())
    }
}

/// Gives an overlay window keyboard focus without activating the app (Windows: makes it the
/// foreground window, and [`unfocus_overlay`] gives the foreground back). [`Unsupported`] where an
/// overlay window gets no keyboard (an X11 override-redirect window).
pub fn focus_overlay(window: &dyn raw_window_handle::HasWindowHandle) -> Result<()> {
    #[cfg(target_os = "macos")]
    return macos::focus_overlay(window);

    #[cfg(target_os = "windows")]
    return windows::overlay::focus_overlay(window);

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = window;
        Err(Unsupported("keyboard focus for overlay windows").into())
    }
}

/// Gives keyboard focus back from an overlay window to the app the user works in; [`Unsupported`]
/// where [`focus_overlay`] is.
pub fn unfocus_overlay(window: &dyn raw_window_handle::HasWindowHandle) -> Result<()> {
    #[cfg(target_os = "macos")]
    return macos::unfocus_overlay(window);

    #[cfg(target_os = "windows")]
    return windows::overlay::unfocus_overlay(window);

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = window;
        Err(Unsupported("keyboard focus for overlay windows").into())
    }
}

/// A PNG preview of a file that fits in `width` × `height` points at `scale` pixels per point:
/// Quick Look's thumbnail (images, PDF, a video still, documents), else the file type's icon;
/// on Linux the shared thumbnail cache's, else an error.
/// Blocks for up to a few seconds: call it off the main thread.
pub fn file_thumbnail(
    path: &std::path::Path,
    width: f64,
    height: f64,
    scale: f64,
) -> Result<Vec<u8>> {
    #[cfg(target_os = "macos")]
    return macos::file_thumbnail(path, width, height, scale);

    #[cfg(target_os = "linux")]
    return linux::file_thumbnail(path, width, height, scale);

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (path, width, height, scale);
        Err(Unsupported("file previews").into())
    }
}

/// The steps of [`file_thumbnail`] around a backend's two renderers: fails when `exists` says
/// `path` is missing (calling neither), else `preview` and, when that fails, `type_icon`, each with
/// the wanted size in pixels (the larger side × `scale`, rounded). A failed `type_icon`'s error is
/// the one returned.
pub fn thumbnail_with(
    path: &std::path::Path,
    width: f64,
    height: f64,
    scale: f64,
    exists: impl FnOnce(&std::path::Path) -> bool,
    preview: impl FnOnce(u32) -> Result<Vec<u8>>,
    type_icon: impl FnOnce(u32) -> Result<Vec<u8>>,
) -> Result<Vec<u8>> {
    if !exists(path) {
        anyhow::bail!("{} does not exist", path.display());
    }
    let pixels = (width.max(height) * scale).round() as u32;
    preview(pixels).or_else(|_| type_icon(pixels))
}

/// CPU time since boot, in scheduler ticks of all cores.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CpuTicks {
    pub busy: u64,
    pub total: u64,
}

/// How hard the OS is pressed for memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryPressure {
    Normal,
    Warning,
    Critical,
}

/// One reading of the machine's load (see [`system_sample`]).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SystemSample {
    pub cpu: CpuTicks,
    /// Bytes in use: on macOS Activity Monitor's "Memory Used" (app + wired + compressed), on
    /// Linux `MemTotal` − `MemAvailable`, on Windows the physical memory without the available.
    pub memory_used: u64,
    pub memory_total: u64,
    /// The OS's memory pressure, when it reports one.
    pub memory_pressure: Option<MemoryPressure>,
    /// Swap bytes (used, total).
    pub swap: Option<(u64, u64)>,
    /// The GPU's utilisation in percent, when the GPU reports it; always `None` where the
    /// [`Capabilities::gpu_sample`] capability is absent.
    pub gpu_percent: Option<f64>,
}

/// Reads CPU, memory, swap and (where offered) GPU load. Needs no permission; takes well under a
/// millisecond, except where the GPU load comes from `nvidia-smi` (Linux): up to a second.
pub fn system_sample() -> Result<SystemSample> {
    #[cfg(target_os = "macos")]
    return macos::system_sample();

    #[cfg(target_os = "linux")]
    return linux::monitor::system_sample();

    #[cfg(target_os = "windows")]
    return windows::sampler::system_sample();

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    Err(Unsupported("the system monitor").into())
}

/// Facts about this machine that do not change while the app runs; each is `None` when the
/// OS does not tell.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MachineFacts {
    /// The OS product version, such as "15.1".
    pub os_version: Option<String>,
    /// The model identifier, such as "Mac15,3".
    pub model: Option<String>,
    /// The processor's name, such as "Apple M3".
    pub chip: Option<String>,
    /// Installed memory in bytes.
    pub memory: Option<u64>,
    /// When the system started.
    pub boot_time: Option<std::time::SystemTime>,
}

/// Reads the [`MachineFacts`] from the OS, anew on each call.
pub fn machine_facts() -> MachineFacts {
    #[cfg(target_os = "macos")]
    return macos::machine_facts();

    #[cfg(target_os = "linux")]
    return linux::machine::machine_facts();

    #[cfg(target_os = "windows")]
    return MachineFacts {
        memory: windows::sampler::installed_memory(),
        ..MachineFacts::default()
    };

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    MachineFacts::default()
}

/// Prepares the environment GPUI reads to pick its display server. Call it in `main` right before
/// GPUI starts, while no other thread runs; does nothing outside Linux.
pub fn choose_display_backend() {
    #[cfg(target_os = "linux")]
    linux::choose_display_backend();
}

/// The OS version as the OS writes it ("15.1", "Ubuntu 24.04.1 LTS",
/// "Microsoft Windows [Version 10.0.22631.4317]"); `None` when it cannot be read.
pub fn os_version() -> Option<String> {
    #[cfg(target_os = "macos")]
    return macos::machine_facts().os_version;

    #[cfg(target_os = "linux")]
    return linux::os_release::pretty_name(&std::fs::read_to_string("/etc/os-release").ok()?);

    #[cfg(target_os = "windows")]
    {
        let output = no_console_window(std::process::Command::new("cmd").args(["/c", "ver"]))
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
        (output.status.success() && !text.is_empty()).then_some(text)
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    None
}

/// The user's full name as the OS has it (`None` when empty or unknown). It is personal data:
/// show it, never store or log it.
pub fn user_full_name() -> Option<String> {
    #[cfg(target_os = "macos")]
    return macos::user_full_name();

    #[cfg(target_os = "linux")]
    return linux::user::user_full_name();

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    None
}

/// The user's short (login) name, `None` when unknown. Personal data, as [`user_full_name`].
pub fn user_name() -> Option<String> {
    #[cfg(target_os = "macos")]
    return macos::user_name();

    #[cfg(target_os = "linux")]
    return linux::user::user_name();

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    None
}

/// The user's preferred languages as BCP 47 tags (`uk-UA`, `es-419`), most preferred first;
/// empty when the OS gives none. Read at each call.
pub fn preferred_languages() -> Vec<String> {
    #[cfg(target_os = "windows")]
    return windows::joined_languages(sys_locale::get_locales(), windows::profile_languages());

    #[cfg(not(target_os = "windows"))]
    sys_locale::get_locales().collect()
}

/// A media key, as the keyboard's play / pause, next and previous keys send it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKey {
    PlayPause,
    Next,
    Previous,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaKeyError {
    /// Posting key events needs a permission (Accessibility on macOS; not asked for here).
    NeedsAccessibility,
    /// No media player is running to take the key (Linux: none on the session bus).
    NoPlayer,
    Failed(String),
}

impl std::fmt::Display for MediaKeyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MediaKeyError::NeedsAccessibility => f.write_str(os_words().media_keys_hint),
            MediaKeyError::NoPlayer => f.write_str("no media player is running"),
            MediaKeyError::Failed(reason) => write!(f, "the media key was not sent: {reason}"),
        }
    }
}

impl std::error::Error for MediaKeyError {}

/// Sends `key` (down, then up) as the system media key: macOS hands it to whatever it treats as the
/// current player (needs Accessibility; never prompts); on Linux it is the MPRIS call of the player
/// [`linux::media::choose`] picks; on Windows the current media session's call, else the key
/// itself. Linux and Windows answer within [`media::BUDGET`].
pub fn send_media_key(key: MediaKey) -> std::result::Result<(), MediaKeyError> {
    #[cfg(target_os = "macos")]
    return macos::send_media_key(key);

    #[cfg(target_os = "linux")]
    return linux::media::send_media_key(key);

    #[cfg(target_os = "windows")]
    return windows::media::send_media_key(key);

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = key;
        Err(MediaKeyError::Failed(
            Unsupported("the media keys").to_string(),
        ))
    }
}

pub use linux::media::Status as PlaybackStatus;

/// A media player that takes commands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaPlayer {
    /// Its own address, for [`command_player`] (on Linux the MPRIS bus name, on Windows the media
    /// session's AppUserModelID).
    pub id: String,
    /// The process that runs it, when the system says (never on Windows).
    pub pid: Option<Pid>,
    /// The desktop-file id it names, without `.desktop`; on Windows the app part of its
    /// AppUserModelID ([`crate::windows::media_names::player_name`]).
    pub desktop_entry: Option<String>,
    /// Its own name for itself ("VLC media player"; on Windows the app's display name).
    pub identity: Option<String>,
    pub status: PlaybackStatus,
}

/// What [`command_player`] asks one player to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayerCommand {
    Play,
    Pause,
    PlayPause,
}

/// Every media player that takes commands ([`Capability::PerAppPlayback`]); on Linux the MPRIS
/// players on the session bus, on Windows the media sessions, read within [`media::LIST_BUDGET`].
/// Not on the main thread.
pub fn media_players() -> std::result::Result<Vec<MediaPlayer>, MediaKeyError> {
    #[cfg(target_os = "linux")]
    return linux::media::media_players();

    #[cfg(target_os = "windows")]
    return windows::media::media_players();

    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    Err(MediaKeyError::Failed(
        Unsupported("commanding one media player").to_string(),
    ))
}

/// Sends `command` to the player `id` (a [`MediaPlayer::id`]) only. Not on the main thread.
pub fn command_player(id: &str, command: PlayerCommand) -> std::result::Result<(), MediaKeyError> {
    #[cfg(target_os = "linux")]
    return linux::media::command_player(id, command);

    #[cfg(target_os = "windows")]
    return windows::media::command_player(id, command);

    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        let _ = (id, command);
        Err(MediaKeyError::Failed(
            Unsupported("commanding one media player").to_string(),
        ))
    }
}

/// Plays the system sound `name` (one of /System/Library/Sounds, such as "Glass") once,
/// at the system volume; false when there is no such sound (on Linux: no freedesktop sound
/// for it or no player). Returns at once.
pub fn play_system_sound(name: &str) -> bool {
    #[cfg(target_os = "macos")]
    return macos::play_system_sound(name);

    #[cfg(target_os = "linux")]
    return linux::sound::play_system_sound(name);

    #[cfg(target_os = "windows")]
    return windows::play_system_sound(name);

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = name;
        false
    }
}

/// Plays one sound (a fake in tests, so they never play it).
pub trait Sounder: Send + Sync {
    fn play(&self);
}

/// Plays the system sound it names ([`play_system_sound`]); logs when that cannot.
pub struct SystemSounder(pub &'static str);

impl Sounder for SystemSounder {
    fn play(&self) {
        if !play_system_sound(self.0) {
            log::warn!("the system sound {} could not play", self.0);
        }
    }
}

/// What the colour loupe gives: the picked colour as sRGB components from 0 to 1, `None` when
/// the user cancelled (Esc or the desktop's dialog), or why the picker failed after it started
/// (a portal that refused or broke, a hook that could not be set).
pub type OnColorPicked =
    Box<dyn FnOnce(std::result::Result<Option<[f64; 3]>, ColorPickFailure>) + Send>;

/// Why the desktop gave no colour, where a person can be told more than "it failed". Carried
/// inside `anyhow::Error`, so callers can `downcast_ref` it.
///
/// Decision record: `docs/adr/0140-failures-say-why-in-the-apps-language.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorPickProblem {
    /// The desktop offers no colour picker, or one too old.
    NoPicker,
    /// The desktop answered without a colour, and not because the user cancelled.
    Refused,
}

impl std::fmt::Display for ColorPickProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NoPicker => "the desktop has no colour picker",
            Self::Refused => "the desktop refused the colour pick",
        })
    }
}

impl std::error::Error for ColorPickProblem {}

/// Why a colour pick that started gave no colour.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColorPickFailure {
    /// `None`: anything else.
    pub problem: Option<ColorPickProblem>,
    /// The raw detail for the log and for agents, in English; never for the screen.
    pub detail: String,
}

/// A picker's run as [`OnColorPicked`] takes it: an error or a panic becomes the failure, whose
/// detail is also logged.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows", test))]
fn pick_outcome(
    run: std::thread::Result<Result<Option<[f64; 3]>>>,
) -> std::result::Result<Option<[f64; 3]>, ColorPickFailure> {
    let failure = match run {
        Ok(Ok(colour)) => return Ok(colour),
        Ok(Err(error)) => ColorPickFailure {
            problem: error.downcast_ref().copied(),
            detail: format!("{error:#}"),
        },
        Err(panic) => ColorPickFailure {
            problem: None,
            detail: panic_text(panic.as_ref()),
        },
    };
    log::warn!("the colour picker failed: {}", failure.detail);
    Err(failure)
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows", test))]
fn panic_text(panic: &(dyn std::any::Any + Send)) -> String {
    panic
        .downcast_ref::<&str>()
        .map(|text| (*text).to_string())
        .or_else(|| panic.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "a panic".into())
}

/// Shows the system colour loupe (it needs no screen-recording permission). Returns at once;
/// `on_done` runs once when the user clicked or cancelled: on macOS on the main thread, on
/// Linux (the portal's picker) and Windows (Toolcrab's own loupe; one pick at a time, a second
/// call while one runs is an error) on a worker thread. Main thread only.
pub fn pick_color(on_done: OnColorPicked) -> Result<()> {
    #[cfg(target_os = "macos")]
    return macos::pick_color(on_done);

    #[cfg(target_os = "linux")]
    return linux::pick_color(on_done);

    #[cfg(target_os = "windows")]
    return windows::color::pick_color(on_done);

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = on_done;
        Err(Unsupported("picking a colour").into())
    }
}

/// Opens a file in its default app (an image in Preview, and so on). An error when the
/// system could not open it, such as when no app opens its type; on macOS and Linux it does not
/// name the file.
///
/// Not for the UI thread: it may wait up to two seconds for the system's answer. Without one by
/// then the file counts as opened.
pub fn open_file(path: &std::path::Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    return macos::open_file(path);

    #[cfg(target_os = "linux")]
    return linux::open_file(path);

    #[cfg(target_os = "windows")]
    return windows::files::open(path);

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = path;
        Err(Unsupported("opening files").into())
    }
}

/// Opens `folder` in the file manager; where [`REVEALS_FILES`] is false, the way to show a file is
/// to open its folder.
pub fn open_folder(folder: &std::path::Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    return macos::start_open(folder);

    #[cfg(target_os = "linux")]
    return linux::start_open(folder);

    #[cfg(target_os = "windows")]
    return windows::files::open(folder);

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = folder;
        Err(Unsupported("opening folders").into())
    }
}

/// Shows several files selected in the file manager.
pub fn reveal_files(paths: &[PathBuf]) -> Result<()> {
    #[cfg(target_os = "macos")]
    return macos::reveal_files(paths);

    #[cfg(target_os = "linux")]
    return linux::reveal_files(paths);

    #[cfg(target_os = "windows")]
    return windows::files::reveal(paths);

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = paths;
        Err(Unsupported("revealing files").into())
    }
}

/// The microphone mute of the default input device now; [`ControlState::Absent`] too where
/// Toolcrab has no audio ([`Capabilities::per_app_volume`]). Reads a device property only (no
/// audio input starts, so no microphone permission). Not for the main thread.
pub fn input_mute() -> ControlState<bool> {
    #[cfg(target_os = "macos")]
    return macos::current_mute(macos::MuteSide::Input);

    #[cfg(target_os = "linux")]
    return linux::audio::system::input_mute();

    #[cfg(target_os = "windows")]
    return windows::audio::current_mute(AudioSide::Input);

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    ControlState::Absent
}

/// A place in the system's settings the app may send the user to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemSetting {
    /// Where apps are allowed to capture other apps' audio.
    AudioCapture,
    /// Where apps are allowed to use the microphone.
    Microphone,
    /// Where apps are allowed to read the user's folders.
    FilesAndFolders,
}

/// The macOS System Settings pane where audio capture is allowed for apps.
const AUDIO_CAPTURE_SETTINGS_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_AudioCapture";
/// The macOS System Settings pane where the microphone is allowed for apps.
const MICROPHONE_SETTINGS_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone";
/// The macOS System Settings pane where apps are allowed to read the user's folders.
#[cfg(any(target_os = "macos", test))]
const FILES_AND_FOLDERS_SETTINGS_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_FilesAndFolders";
/// The macOS System Settings pane where apps are allowed to control the computer.
#[cfg(any(target_os = "macos", test))]
const ACCESSIBILITY_SETTINGS_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility";

/// The macOS System Settings pane where apps are allowed to post notifications.
#[cfg(target_os = "macos")]
const NOTIFICATIONS_SETTINGS_URL: &str =
    "x-apple.systempreferences:com.apple.Notifications-Settings.extension";

pub fn open_system_settings(setting: SystemSetting) -> Result<()> {
    #[cfg(target_os = "macos")]
    return match setting {
        SystemSetting::AudioCapture => open_url(AUDIO_CAPTURE_SETTINGS_URL),
        SystemSetting::Microphone => open_url(MICROPHONE_SETTINGS_URL),
        SystemSetting::FilesAndFolders => open_url(FILES_AND_FOLDERS_SETTINGS_URL),
    };

    #[cfg(target_os = "windows")]
    {
        let _ = (AUDIO_CAPTURE_SETTINGS_URL, MICROPHONE_SETTINGS_URL);
        windows::open_url(windows::settings::page(setting))
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (setting, AUDIO_CAPTURE_SETTINGS_URL, MICROPHONE_SETTINGS_URL);
        Err(Unsupported("opening the system's settings").into())
    }
}

/// Keeps the machine awake while the guard lives ([`AwakeGuard::end`] or the guard's process ending
/// lets it sleep again).
pub trait AwakeGuard: Send {
    /// True once the guard ended by itself (on macOS: its `caffeinate` exited).
    fn has_ended(&mut self) -> bool;
    /// Ends the guard; the machine may sleep again.
    fn end(&mut self);
}

/// The desktop was asked to keep the machine awake and answered with an error. Carried inside
/// `anyhow::Error`, so callers can `downcast_ref` it.
///
/// Decision record: `docs/adr/0140-failures-say-why-in-the-apps-language.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeepAwakeRefused;

impl std::fmt::Display for KeepAwakeRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the desktop refused to keep the machine awake")
    }
}

impl std::error::Error for KeepAwakeRefused {}

/// Starts keeping the display and the system awake, until the guard ends or this app ends (also
/// after a crash). The error is also logged: [`Unsupported`] where the session offers no way (and
/// in a Windows test build), [`KeepAwakeRefused`], or the system's own error.
pub fn keep_awake() -> Result<Box<dyn AwakeGuard>> {
    #[cfg(target_os = "macos")]
    let started = macos::keep_awake();

    #[cfg(target_os = "linux")]
    let started = linux::keep_awake();

    #[cfg(target_os = "windows")]
    let started = windows::awake::keep_awake();

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    let started: Result<Box<dyn AwakeGuard>> = Err(Unsupported("keeping the machine awake").into());

    started.inspect_err(|error| log::warn!("keep awake did not start: {error:#}"))
}

/// Opens the system's terminal app (in the home folder on Linux); offered where
/// [`Capabilities::terminal`] is.
pub fn open_terminal() -> Result<()> {
    #[cfg(target_os = "macos")]
    return macos::start_open(std::path::Path::new(
        "/System/Applications/Utilities/Terminal.app",
    ));

    #[cfg(target_os = "linux")]
    return linux::programs::open_terminal();

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    Err(Unsupported("opening a terminal").into())
}

/// For a CLI run, joins the console of the parent process (Windows: the terminal that started
/// it) and gives the std handles that are missing that console; a handle that is already set
/// (a pipe, a file) is kept. A no-op without a parent console and on other OSes. Never call it
/// for a GUI start (a terminal's console ends its processes when it closes) or for `mcp`,
/// which uses the pipes it was given.
pub fn join_parent_console() {
    #[cfg(target_os = "windows")]
    windows::console::join_parent();
}

/// For a GUI start, clears the std handles that are consoles (Windows: inherited from a
/// launcher's terminal), so a write after that terminal closes cannot fail; files and pipes
/// are kept. A no-op on other OSes.
pub fn drop_console_handles() {
    #[cfg(target_os = "windows")]
    windows::console::drop_console_handles();
}

/// The OS's entry that starts the app at login, against the command `wanted`: a LaunchAgent on
/// macOS, an XDG autostart entry on Linux, a `Run` value on Windows. [`Unsupported`] where
/// [`Capabilities::launch_at_login`] is absent, as in every test build.
pub fn launch_at_login(wanted: &LoginCommand) -> Result<LoginItem> {
    if !login_item::support().usable() {
        return Err(Unsupported("launching at login").into());
    }
    #[cfg(target_os = "macos")]
    let entry = macos::login_item::read()?;
    #[cfg(target_os = "linux")]
    let entry = linux::login_item::read()?;
    #[cfg(target_os = "windows")]
    let entry = windows::autostart::read()?;
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    let entry = None;
    Ok(LoginItem::of(entry.as_ref(), wanted))
}

/// Asks for the login entry of `command` back after the system's own switch turned it off
/// ([`LoginItem::OffBySystem`]). Where Toolcrab may switch it on (Windows, Linux) the entry is
/// written afresh, which drops the switch's record; where only the user may (macOS), or a rewrite
/// leaves it off, its switch's page opens. Call only on an explicit user action. Returns whether it
/// is on now.
pub fn request_launch_at_login(command: &LoginCommand) -> bool {
    let on = |item: Result<LoginItem>| matches!(item, Ok(LoginItem::On { .. }));
    #[cfg(not(target_os = "macos"))]
    let rewrite = || -> Result<LoginItem> {
        set_launch_at_login(false, command)?;
        set_launch_at_login(true, command)?;
        launch_at_login(command)
    };
    #[cfg(target_os = "macos")]
    let rewrite = || launch_at_login(command);
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    if let Some(page) = login_item::SYSTEM_SWITCH.and_then(login_item::SystemSwitch::page) {
        return request_with(
            page,
            || {
                if on(rewrite()) {
                    Answer::Granted
                } else {
                    Answer::NoPrompt
                }
            },
            open_url,
        );
    }
    let item = rewrite();
    if let Err(error) = &item {
        log::error!("launch at login: {error:#}");
    }
    on(item)
}

/// Writes the entry that starts `command` at login (`enabled`), or removes it. It takes effect
/// at the next login; nothing is started now. To write a program that is not a file now, or that
/// goes away with this process, is [`ProgramProblem::Gone`] and leaves the entry as it was.
pub fn set_launch_at_login(enabled: bool, command: &LoginCommand) -> Result<()> {
    if !login_item::support().usable() {
        return Err(Unsupported("launching at login").into());
    }
    #[cfg(target_os = "linux")]
    use linux::login_item as os;
    #[cfg(target_os = "macos")]
    use macos::login_item as os;
    #[cfg(target_os = "windows")]
    use windows::autostart as os;
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    return if enabled {
        command.check_program(own_program::is_lasting_file)?;
        os::write(command)
    } else {
        os::remove()
    };
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = (enabled, command);
        Err(Unsupported("launching at login").into())
    }
}

/// The program the OS's entry starts at login ([`launch_at_login`]); `None` when there is no
/// entry. [`Unsupported`] where [`Capabilities::launch_at_login`] is absent, as in every test build.
pub fn login_entry_program() -> Result<Option<EntryProgram>> {
    if !login_item::support().usable() {
        return Err(Unsupported("launching at login").into());
    }
    #[cfg(target_os = "macos")]
    return macos::login_item::read_program();
    #[cfg(target_os = "linux")]
    return linux::login_item::read_program();
    #[cfg(target_os = "windows")]
    return windows::autostart::read_program();
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    Ok(None)
}

/// Removes the entry that starts the app at login when it starts `program` or a program that is
/// gone ([`kept_for`]); `program` is the path the entry is written with ([`lasting_program`]). On
/// Windows the system's own switch for it goes too. A running Toolcrab with the setting on writes
/// the entry back, so it must have stopped before. Fails with [`Unsupported`] where
/// [`Capabilities::launch_at_login`] is absent, as in every test build.
///
/// Unlike [`set_launch_at_login`], which removes the entry whatever it starts.
pub fn remove_login_entry(program: &std::path::Path) -> EntryRemoval {
    os_entry::remove_own(login_entry_program(), program, || {
        #[cfg(target_os = "macos")]
        return macos::login_item::remove();
        #[cfg(target_os = "linux")]
        return linux::login_item::remove();
        #[cfg(target_os = "windows")]
        return windows::autostart::remove();
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        Ok(())
    })
}

/// The program that the entry of `app_id` in the user's apps menu starts; `None` when there is no
/// entry. Linux only: [`Unsupported`] on the other systems and in every test build.
pub fn menu_entry_program(app_id: &str) -> Result<Option<EntryProgram>> {
    #[cfg(target_os = "linux")]
    if linux::PROBES_TOUCH_SYSTEM {
        return linux::desktop_entry::read_program(&linux::desktop_entry::own_data_home()?, app_id);
    }
    let _ = app_id;
    Err(Unsupported("the user's apps menu").into())
}

/// Whether the icon added with the entry of `app_id` in the user's apps menu is there, also without
/// the entry. Linux only: [`Unsupported`] on the other systems and in every test build.
pub fn menu_icon_there(app_id: &str) -> Result<bool> {
    #[cfg(target_os = "linux")]
    if linux::PROBES_TOUCH_SYSTEM {
        return linux::desktop_entry::has_icon(&linux::desktop_entry::own_data_home()?, app_id);
    }
    let _ = app_id;
    Err(Unsupported("the user's apps menu").into())
}

/// Removes the entry of `app_id` from the user's apps menu, with the icon added beside it, when
/// it starts `program` or a program that is gone ([`kept_for`]); `program` is the path the entry
/// is written with ([`lasting_program`]). An entry that is kept keeps its icon; an icon without an
/// entry is removed too. Linux only: fails with [`Unsupported`] on the other systems and in every
/// test build.
pub fn remove_menu_entry(app_id: &str, program: &std::path::Path) -> EntryRemoval {
    #[cfg(target_os = "linux")]
    if linux::PROBES_TOUCH_SYSTEM {
        return match linux::desktop_entry::own_data_home() {
            Ok(data_home) => linux::desktop_entry::remove(&data_home, app_id, program),
            Err(error) => EntryRemoval::Failed(error),
        };
    }
    let _ = (app_id, program);
    EntryRemoval::Failed(Unsupported("the user's apps menu").into())
}

/// What became of the permissions the user granted, after [`reset_permissions`].
#[derive(Debug)]
pub enum PermissionsReset {
    /// The system's tool says it took them back.
    Done,
    /// This system has none to reset by app, or this is a test build.
    Unsupported,
    /// The error is the reason the system gave. Some may be reset, and asking again is safe.
    Failed(anyhow::Error),
}

/// Takes back everything the user allowed the app [`APP_ID`] in macOS's Privacy & Security, for
/// this user and for every copy of the app with that id: Accessibility, the microphone, system
/// audio, folders. The permission for notifications and the Login Items list are not among them.
/// The app bundle must still be on the disk, or it fails. macOS only, never in a test build.
/// Blocks for up to ten seconds.
pub fn reset_permissions() -> PermissionsReset {
    #[cfg(target_os = "macos")]
    if !cfg!(any(test, feature = "test-support")) {
        return match macos::permissions::reset(APP_ID) {
            Ok(()) => PermissionsReset::Done,
            Err(error) => PermissionsReset::Failed(error),
        };
    }
    PermissionsReset::Unsupported
}

/// The system's audio processes (Core Audio on macOS, the PulseAudio protocol on Linux, the
/// Core Audio APIs on Windows, never in a test build there).
pub fn system_audio_source() -> Result<Box<dyn AudioSource>> {
    #[cfg(target_os = "macos")]
    return Ok(Box::new(macos::MacAudioSource));

    #[cfg(target_os = "linux")]
    return Ok(linux::audio::system::source());

    #[cfg(target_os = "windows")]
    return windows::audio::source();

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    Err(Unsupported("audio").into())
}

/// What became of the volumes and output devices of other apps that an earlier run left changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VolumesBack {
    /// No list of changes was left, or the audio of this run keeps it.
    NothingLeft,
    All,
    /// All but those of these apps, by name: they are closed, or the change was refused.
    Except(Vec<String>),
}

impl VolumesBack {
    /// [`VolumesBack::Except`] the apps `names`, each once and sorted; without any
    /// [`VolumesBack::All`].
    pub fn except(names: impl IntoIterator<Item = String>) -> Self {
        let names: std::collections::BTreeSet<String> = names.into_iter().collect();
        if names.is_empty() {
            VolumesBack::All
        } else {
            VolumesBack::Except(names.into_iter().collect())
        }
    }
}

/// Whether a list of changed volumes of other apps is there: this or an earlier run changed some
/// and did not give all back. Always false on macOS, where a changed volume ends with its process.
pub fn app_volumes_left() -> bool {
    #[cfg(target_os = "windows")]
    return windows::audio::volumes_left();

    #[cfg(target_os = "linux")]
    return linux::audio::system::volumes_left();

    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    false
}

/// Gives back the per-app volumes an earlier run changed and could not put back, also while the
/// Per-app audio module is off: to the apps that have a sound stream open now. On Windows a running
/// Toolcrab goes on with the others as they play again. An error when the sound system does not
/// answer; the list stays then. Not before the modules started, and not beside another process that
/// changes volumes. Blocking.
pub fn give_back_app_volumes() -> Result<VolumesBack> {
    #[cfg(target_os = "windows")]
    return windows::audio::give_back_at_start();

    #[cfg(target_os = "linux")]
    return linux::audio::system::give_back_at_start();

    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    Ok(VolumesBack::NothingLeft)
}

/// What the checks of the undocumented sound interfaces found, by name, in words for a problem
/// report: `default_device` (choosing the default device) and `app_device` (an app's own
/// device). Windows only; empty elsewhere and in a test build.
pub fn interface_checks() -> Vec<(&'static str, &'static str)> {
    #[cfg(target_os = "windows")]
    return [
        windows::audio::policy_report().map(|check| ("default_device", check.word())),
        windows::audio::app_policy_report().map(|check| ("app_device", check.word())),
    ]
    .into_iter()
    .flatten()
    .collect();

    #[cfg(not(target_os = "windows"))]
    Vec::new()
}

/// The regular app (with a Dock icon) a process belongs to; helper processes map to their app.
/// Safe to call from any thread.
pub fn owning_app(pid: Pid) -> Option<AppInfo> {
    #[cfg(target_os = "macos")]
    return macos::owning_app(pid);

    #[cfg(target_os = "linux")]
    return linux::app_system::owning_app(pid);

    #[cfg(target_os = "windows")]
    return windows::apps::owning_app(pid);

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = pid;
        None
    }
}

/// One process as the kernel reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessSample {
    pub pid: Pid,
    pub ppid: Pid,
    pub uid: u32,
    pub name: String,
    /// The executable; `None` for another user's process.
    pub path: Option<String>,
    /// Start time in microseconds since 1970: with the pid it names one process run.
    pub started_us: i64,
    /// User + system CPU time in nanoseconds; `None` when it cannot be read.
    pub cpu_ns: Option<u64>,
    /// Resident memory in bytes (0 when it cannot be read).
    pub resident: u64,
}

/// A TCP socket in the LISTEN state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListeningPort {
    pub port: u16,
    /// `*` for every address, else the IPv4 or IPv6 address.
    pub address: String,
    pub pid: Pid,
}

/// The real user id of this process (Windows: the fixed id its user's processes carry).
pub fn current_uid() -> u32 {
    #[cfg(unix)]
    return unix::current_uid();

    #[cfg(target_os = "windows")]
    return windows::process_table::OUR_UID;

    #[cfg(not(any(unix, target_os = "windows")))]
    u32::MAX
}

/// Every process of the current user (other users' processes are not listed).
pub fn user_processes() -> Vec<ProcessSample> {
    #[cfg(target_os = "macos")]
    return macos::user_processes();

    #[cfg(target_os = "linux")]
    return linux::processes::user_processes();

    #[cfg(target_os = "windows")]
    return windows::processes::user_processes();

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    Vec::new()
}

/// One process of any user, or `None` when no process has this pid.
pub fn process_info(pid: Pid) -> Option<ProcessSample> {
    #[cfg(target_os = "macos")]
    return macos::process(pid);

    #[cfg(target_os = "linux")]
    return linux::processes::process(pid);

    #[cfg(target_os = "windows")]
    return windows::processes::process(pid);

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = pid;
        None
    }
}

/// The TCP sockets `pid` listens on (one entry per IPv4 / IPv6 socket). Only the current
/// user's processes can be read.
pub fn listening_ports(pid: Pid) -> Vec<ListeningPort> {
    #[cfg(target_os = "macos")]
    return macos::listening_ports(pid);

    #[cfg(target_os = "linux")]
    return linux::processes::listening_ports(pid);

    #[cfg(target_os = "windows")]
    return windows::processes::listening_ports(pid);

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = pid;
        Vec::new()
    }
}

/// The command line of this user's process `pid` as its arguments, the program as started
/// first; `None` when it cannot be read (another user's process, one that has exited).
pub fn process_args(pid: Pid) -> Option<Vec<String>> {
    #[cfg(target_os = "macos")]
    return macos::process_args(pid);

    #[cfg(target_os = "linux")]
    return linux::processes::process_args(pid);

    #[cfg(target_os = "windows")]
    return windows::processes::process_args(pid);

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = pid;
        None
    }
}

/// The AppImage file this user's process `pid` runs from ([`appimage_program`]); `None` outside one,
/// when it cannot be read and on other systems than Linux.
pub fn process_appimage(pid: Pid) -> Option<std::path::PathBuf> {
    #[cfg(target_os = "linux")]
    return linux::processes::appimage(pid);

    #[cfg(not(target_os = "linux"))]
    {
        let _ = pid;
        None
    }
}

/// The current working directory of `pid`; `None` on Windows (only another process's memory
/// holds it).
pub fn working_dir(pid: Pid) -> Option<String> {
    #[cfg(target_os = "macos")]
    return macos::working_dir(pid);

    #[cfg(target_os = "linux")]
    return linux::processes::working_dir(pid);

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = pid;
        None
    }
}

/// Ends `pid` the way `mode` says: on Unix SIGTERM or SIGKILL; on Windows `WM_CLOSE` to its windows
/// ([`ForceNeeded`] when it has none) or TerminateProcess. Refuses pid 0 and 1 (Windows: 0 and 4);
/// every other check (owner, protected names, pid reuse) is the caller's.
pub fn stop_process(pid: Pid, mode: StopMode) -> Result<()> {
    #[cfg(unix)]
    if capabilities().processes.usable() {
        return unix::stop(pid, mode);
    }
    #[cfg(target_os = "windows")]
    if capabilities().processes.usable() {
        return windows::processes::stop(pid, mode);
    }
    let _ = (pid, mode);
    Err(Unsupported("stopping processes").into())
}

#[cfg(test)]
mod tests {
    #[test]
    fn too_short_counts_the_characters_without_the_surrounding_whitespace() {
        use super::{MIN_CHARS, too_short};
        let short = "a".repeat(MIN_CHARS - 1);
        for (text, want) in [
            (String::new(), true),
            ("   ".into(), true),
            (short.clone(), true),
            (format!("  {short}\n"), true),
            ("é".repeat(MIN_CHARS - 1), true),
            ("é".repeat(MIN_CHARS), false),
            (format!(" {} ", "b".repeat(MIN_CHARS)), false),
        ] {
            assert_eq!(too_short(&text), want, "{text:?}");
        }
    }

    #[test]
    fn a_text_field_and_an_unknown_place_take_text() {
        use super::Editability;
        assert!(Editability::Editable.takes_text());
        assert!(Editability::Unknown.takes_text(), "treated as a text field");
        assert!(!Editability::ReadOnly.takes_text());
    }

    #[test]
    fn only_a_failed_backup_exclusion_is_logged() {
        use super::{BackupExclusionError, backup_note};
        let dir = std::path::Path::new("/tmp/history");
        assert_eq!(backup_note(dir, &Ok(())), None);
        assert_eq!(
            backup_note(dir, &Err(BackupExclusionError::Unsupported)),
            None,
            "an OS without the flag is no error"
        );
        let note = backup_note(
            dir,
            &Err(BackupExclusionError::Failed("disk says no".into())),
        );
        assert!(
            note.as_deref().is_some_and(|note| note
                .starts_with("/tmp/history is not excluded from backups: ")
                && note.contains("disk says no")),
            "{note:?}"
        );
    }

    #[test]
    fn only_a_busy_or_untouched_write_error_says_the_clipboard_was_not_changed() {
        let plain = anyhow::anyhow!("the formatting was not written");
        assert!(!is_pasteboard_untouched(&plain));
        assert!(!is_pasteboard_untouched(
            &plain.context("copying the entry")
        ));
        let busy = anyhow::Error::from(PasteboardBusy).context("opening the clipboard");
        assert!(is_pasteboard_untouched(&busy.context("copying the entry")));
        let lost = anyhow::anyhow!("another app took the clipboard first")
            .context(PasteboardUntouched)
            .context("copying the entry");
        assert!(is_pasteboard_untouched(&lost));
        assert!(!is_pasteboard_busy(&lost), "not worth a retry");
    }

    /// The change count, the last put-back and every write with whether it was concealed.
    type PutBackState = (
        i64,
        Option<(i64, PasteboardContent, RichText)>,
        Vec<(RichText, bool)>,
    );

    /// Its state, and whether another app's copy is still settling (`change_pending`).
    #[derive(Default)]
    struct PutBackBoard(
        std::sync::Mutex<PutBackState>,
        std::sync::atomic::AtomicBool,
    );

    impl PutBackBoard {
        fn writes(&self) -> Vec<(RichText, bool)> {
            self.0.lock().unwrap().2.clone()
        }
    }

    impl Pasteboard for PutBackBoard {
        fn change_count(&self) -> i64 {
            self.0.lock().unwrap().0
        }

        fn change_pending(&self) -> bool {
            self.1.load(std::sync::atomic::Ordering::SeqCst)
        }

        fn read(&self) -> Result<PasteboardRead> {
            Ok(PasteboardRead::Empty)
        }

        fn write(&self, _: &PasteboardContent, rich: &RichText, concealed: bool) -> Result<()> {
            let mut state = self.0.lock().unwrap();
            state.0 += 1;
            state.2.push((rich.clone(), concealed));
            Ok(())
        }

        fn put_back(&self, content: &PasteboardContent, rich: &RichText) -> Result<()> {
            self.write(content, rich, true)?;
            let mut state = self.0.lock().unwrap();
            state.1 = Some((state.0, content.clone(), rich.clone()));
            Ok(())
        }

        fn put_back_content(&self, count: i64) -> Option<(PasteboardContent, RichText)> {
            let state = self.0.lock().unwrap();
            state
                .1
                .as_ref()
                .filter(|(at, ..)| *at == count)
                .map(|(_, content, rich)| (content.clone(), rich.clone()))
        }
    }

    fn bold() -> RichText {
        RichText {
            rtf: Some(b"{\\rtf1 \\b x}".to_vec()),
            html: Some(b"<b>x</b>".to_vec()),
        }
    }

    #[test]
    fn a_restore_puts_back_or_empties_only_while_the_count_is_unchanged() {
        let board = PutBackBoard::default();
        let text = PasteboardContent::Text("earlier".into());
        let rich = bold();
        assert!(
            !board.restore(Some((&text, &rich)), 5).unwrap(),
            "changed since"
        );
        assert!(board.writes().is_empty(), "nothing written");
        assert!(board.restore(Some((&text, &rich)), 0).unwrap());
        assert_eq!(board.writes(), [(bold(), true)], "put back, concealed");
        assert_eq!(board.put_back_content(1), Some((text, bold())));
        assert!(
            board.restore(None, 1).is_err(),
            "nothing to put back: emptied, which this board cannot"
        );
    }

    #[test]
    fn a_copy_still_settling_is_never_written_over_and_counts_as_a_change() {
        let board = PutBackBoard::default();
        let text = PasteboardContent::Text("earlier".into());
        assert!(!board.changed_since(0), "same count, nothing pending");
        assert!(board.changed_since(1), "another count");
        board.1.store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(board.changed_since(0), "same count, a copy pending");
        assert!(!board.restore(Some((&text, &bold())), 0).unwrap());
        assert!(!board.restore(None, 0).unwrap(), "not emptied either");
        assert!(board.writes().is_empty(), "nothing written");
        board.1.store(false, std::sync::atomic::Ordering::SeqCst);
        assert!(board.restore(Some((&text, &bold())), 0).unwrap(), "settled");
        assert_eq!(board.writes(), [(bold(), true)]);
    }

    /// A pasteboard written only exactly: the change count (far from other tests' counts, as
    /// the put-back record is process-wide), what it holds and every exact write.
    struct ExactBoard(std::sync::Mutex<ExactState>);

    type ExactState = (i64, PasteboardSnapshot, Vec<(PasteboardSnapshot, bool)>);

    impl Pasteboard for ExactBoard {
        fn change_count(&self) -> i64 {
            self.0.lock().unwrap().0
        }

        fn read(&self) -> Result<PasteboardRead> {
            Ok(PasteboardRead::Empty)
        }

        fn write(&self, _: &PasteboardContent, _: &RichText, _: bool) -> Result<()> {
            anyhow::bail!("written exactly only")
        }

        fn clear(&self) -> Result<()> {
            let mut state = self.0.lock().unwrap();
            state.0 += 1;
            state.1 = PasteboardSnapshot::default();
            Ok(())
        }

        fn write_snapshot(&self, snapshot: &PasteboardSnapshot, concealed: bool) -> Result<()> {
            let mut state = self.0.lock().unwrap();
            state.0 += 1;
            state.1 = snapshot.clone();
            state.2.push((snapshot.clone(), concealed));
            Ok(())
        }
    }

    #[test]
    fn an_exact_restore_conceals_tells_the_readable_part_and_is_released_exactly() {
        let start = 1_000_000;
        let board = ExactBoard(std::sync::Mutex::new((
            start,
            PasteboardSnapshot::default(),
            Vec::new(),
        )));
        let earlier = PasteboardSnapshot {
            items: vec![vec![
                ("public.utf8-plain-text".into(), b"3\t4".to_vec()),
                ("com.microsoft.excel.xls".into(), vec![0, 255]),
            ]],
        };
        assert_eq!(earlier.bytes(), 5);
        let text = PasteboardContent::Text("3\t4".into());
        let readable = Some((&text, &RichText::default()));
        assert!(
            !board
                .restore_snapshot(&earlier, readable, start - 1)
                .unwrap(),
            "changed since"
        );
        assert!(board.0.lock().unwrap().2.is_empty());
        assert!(board.restore_snapshot(&earlier, readable, start).unwrap());
        assert_eq!(board.0.lock().unwrap().2, [(earlier.clone(), true)]);
        assert_eq!(
            board.put_back_content(start + 1),
            Some((text.clone(), RichText::default()))
        );
        assert_eq!(board.put_back_content(start), None, "only right after it");
        board.release_put_back().unwrap();
        assert_eq!(
            board.0.lock().unwrap().2[1],
            (earlier, false),
            "released exactly"
        );
        assert!(
            board
                .restore_snapshot(&PasteboardSnapshot::default(), None, start + 2)
                .unwrap(),
            "nothing held before: emptied"
        );
        assert_eq!(board.0.lock().unwrap().2.len(), 2, "cleared, not written");
        assert_eq!(board.change_count(), start + 3);
    }

    #[test]
    fn a_put_back_still_held_is_released_as_a_plain_copy_with_its_formatting_once() {
        let board = PutBackBoard::default();
        board.release_put_back().unwrap();
        assert!(board.writes().is_empty(), "nothing was put back");
        let text = PasteboardContent::Text("x".into());
        board.put_back(&text, &bold()).unwrap();
        board.release_put_back().unwrap();
        assert_eq!(board.writes(), [(bold(), true), (bold(), false)]);
        board.release_put_back().unwrap();
        assert_eq!(board.writes().len(), 2, "its own release is no put-back");
        board.put_back(&text, &RichText::default()).unwrap();
        board.write(&text, &RichText::default(), true).unwrap();
        board.release_put_back().unwrap();
        assert_eq!(board.writes().len(), 4, "copied over since");
    }

    use super::*;

    /// A pasteboard that only counts its writes.
    struct Counting(std::sync::atomic::AtomicI64);

    impl Pasteboard for Counting {
        fn change_count(&self) -> i64 {
            self.0.load(std::sync::atomic::Ordering::SeqCst)
        }

        fn read(&self) -> Result<PasteboardRead> {
            Ok(PasteboardRead::Concealed)
        }

        fn write(&self, _: &PasteboardContent, _: &RichText, concealed: bool) -> Result<()> {
            assert!(concealed, "a put-back is concealed");
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }
    }

    #[test]
    fn a_put_back_is_told_only_while_the_pasteboard_still_holds_it() {
        let board = Counting(std::sync::atomic::AtomicI64::new(41));
        assert_eq!(board.put_back_content(41), None, "nothing put back yet");
        let first = PasteboardContent::Text("earlier".into());
        board.put_back(&first, &bold()).unwrap();
        assert_eq!(
            board.put_back_content(42),
            Some((first, bold())),
            "right after it, formatting too"
        );
        assert_eq!(board.put_back_content(41), None, "before it");
        assert_eq!(board.put_back_content(43), None, "another copy since");
        let second = PasteboardContent::Files(vec!["/tmp/a".into()]);
        board.put_back(&second, &RichText::default()).unwrap();
        assert_eq!(
            board.put_back_content(43),
            Some((second, RichText::default())),
            "the newest one"
        );
        assert_eq!(board.put_back_content(42), None, "the older one is gone");
    }

    #[test]
    fn copy_on_select_is_offered_exactly_where_the_system_selections_can_be_read() {
        let offered = capabilities().selection_copy.usable();
        match system_selection() {
            Ok(_) => assert!(offered, "a reader with the capability absent"),
            Err(error) => {
                assert!(!offered, "the capability without a reader");
                assert!(is_unsupported(&error), "{error:#}");
            }
        }
    }

    #[test]
    fn the_fake_selection_answers_a_click_read_with_what_was_set_and_logs_its_ends() {
        let fake = FakeSelection::default();
        let first = SelectionEnd {
            at: Some((3.0, 4.0)),
            from: Some((3.0, 4.0)),
            kind: GestureKind::Click,
            ..SelectionEnd::default()
        };
        assert_eq!(
            fake.read_click(first).unwrap(),
            ClickRead::Nothing,
            "the default"
        );
        let whole = SelectionRead {
            text: "a field".into(),
            app: None,
            editability: Editability::Editable,
            blocks: Vec::new(),
        };
        fake.select_on_click(ClickRead::Selected(whole.clone()));
        let second = SelectionEnd {
            at: Some((5.0, 6.0)),
            ..first
        };
        assert_eq!(fake.read_click(second).unwrap(), ClickRead::Selected(whole));
        fake.select_on_click(ClickRead::Soon);
        assert_eq!(fake.read_click(second).unwrap(), ClickRead::Soon);
        assert_eq!(fake.click_reads(), vec![first, second, second]);
        assert!(fake.reads().is_empty(), "a click read is not a read");
    }

    #[test]
    fn the_fake_selection_answers_a_field_press_with_what_was_set_and_logs_its_ends() {
        let fake = FakeSelection::default();
        let first = SelectionEnd {
            from: Some((3.0, 4.0)),
            window: PressWindow::TitleBar,
            kind: GestureKind::Drag,
            ..SelectionEnd::default()
        };
        assert!(!fake.pressed_in_field(first), "the default");
        fake.press_in_field(true);
        let second = SelectionEnd {
            from: Some((5.0, 6.0)),
            ..first
        };
        assert!(fake.pressed_in_field(second));
        assert_eq!(fake.field_asks(), vec![first, second]);
        assert!(fake.reads().is_empty(), "no read");
        assert!(fake.click_reads().is_empty(), "no click read");
    }

    #[test]
    fn the_fake_selection_reaches_only_the_live_watch_and_logs_its_reads() {
        let fake = FakeSelection::default();
        let end = SelectionEnd {
            at: Some((3.0, 4.0)),
            ..SelectionEnd::default()
        };
        assert!(!fake.end(end), "no watch yet");
        assert_eq!(fake.read(end).unwrap(), None, "nothing selected");
        let selected = SelectionRead {
            text: "two words".into(),
            app: None,
            editability: Editability::ReadOnly,
            blocks: Vec::new(),
        };
        fake.select(Some(selected.clone()));
        let (sent, ended) = std::sync::mpsc::channel();
        let reader = fake.clone();
        let first = fake
            .watch(Box::new(move |gesture| {
                if let SelectionGesture::Selected(end) = gesture {
                    sent.send((end, reader.read(end).unwrap())).unwrap();
                }
            }))
            .unwrap();
        assert!(fake.end(end));
        assert_eq!(
            ended.try_recv().unwrap(),
            (end, Some(Selected::Text(selected)))
        );
        let (later, later_ended) = std::sync::mpsc::channel();
        let second = fake
            .watch(Box::new(move |gesture| later.send(gesture).unwrap()))
            .unwrap();
        drop(first);
        let none = SelectionEnd::default();
        assert!(
            fake.end(none),
            "dropping a replaced watch keeps the newer one"
        );
        assert_eq!(
            later_ended.try_recv().unwrap(),
            SelectionGesture::Selected(none)
        );
        assert!(fake.click());
        assert_eq!(
            later_ended.try_recv().unwrap(),
            SelectionGesture::Click(SelectionEnd {
                kind: GestureKind::Click,
                ..none
            })
        );
        let clicked = SelectionEnd {
            at: Some((5.0, 6.0)),
            from: Some((5.0, 6.0)),
            window: PressWindow::Content,
            kind: GestureKind::Click,
        };
        assert!(fake.click_at(clicked));
        assert_eq!(
            later_ended.try_recv().unwrap(),
            SelectionGesture::Click(clicked)
        );
        assert!(ended.try_recv().is_err());
        drop(second);
        assert!(!fake.end(end), "stopped");
        assert!(!fake.click(), "stopped");
        assert_eq!(fake.reads(), vec![end, end]);
    }

    #[test]
    fn a_timer_mark_is_quantised_to_the_steps() {
        assert_eq!(TrayMark::timer(1.0), TrayMark::Timer(TIMER_STEPS));
        assert_eq!(TrayMark::timer(0.0), TrayMark::Timer(0));
        assert_eq!(TrayMark::timer(0.5), TrayMark::Timer(12));
        assert_eq!(TrayMark::timer(f32::NAN), TrayMark::Timer(0));
        assert_eq!(TrayMark::timer(7.0), TrayMark::Timer(TIMER_STEPS));
        assert_eq!(TrayMark::timer(-1.0), TrayMark::Timer(0));
        let distinct: std::collections::BTreeSet<u8> = (0..=3600)
            .map(|second| match TrayMark::timer(second as f32 / 3600.0) {
                TrayMark::Timer(step) => step,
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(
            distinct.len(),
            usize::from(TIMER_STEPS) + 1,
            "at most so many redraws"
        );
    }

    #[test]
    fn a_panic_is_logged_with_its_message() {
        let caught = |run: fn()| std::panic::catch_unwind(run).unwrap_err();
        assert_eq!(
            panic_text(caught(|| panic!("left != right")).as_ref()),
            "left != right"
        );
        assert_eq!(
            panic_text(caught(|| panic!("{} != {}", 1, 2)).as_ref()),
            "1 != 2",
            "a formatted message"
        );
        assert_eq!(
            panic_text(caught(|| std::panic::panic_any(7_u8)).as_ref()),
            "a panic"
        );
    }

    #[test]
    fn a_pick_ends_with_its_colour_a_cancel_or_why_it_failed() {
        assert_eq!(
            pick_outcome(Ok(Ok(Some([0.0, 0.5, 1.0])))),
            Ok(Some([0.0, 0.5, 1.0]))
        );
        assert_eq!(
            pick_outcome(Ok(Ok(None))),
            Ok(None),
            "a cancel is no failure"
        );
        let failure = |problem, detail: &str| {
            Err(ColorPickFailure {
                problem,
                detail: detail.into(),
            })
        };
        let failed = Err(anyhow::anyhow!("os error 5").context("no hook"));
        assert_eq!(
            pick_outcome(Ok(failed)),
            failure(None, "no hook: os error 5"),
            "with its causes"
        );
        for problem in [ColorPickProblem::NoPicker, ColorPickProblem::Refused] {
            let over = anyhow::anyhow!("denied").context(problem);
            assert_eq!(
                pick_outcome(Ok(Err(over))),
                failure(Some(problem), &format!("{problem}: denied"))
            );
            let under = anyhow::Error::from(problem).context("no colour");
            assert_eq!(
                pick_outcome(Ok(Err(under))),
                failure(Some(problem), &format!("no colour: {problem}")),
                "found under a context"
            );
        }
        let panicked =
            std::panic::catch_unwind(|| -> Result<Option<[f64; 3]>> { panic!("the loupe broke") });
        assert_eq!(pick_outcome(panicked), failure(None, "the loupe broke"));
    }

    /// What `request_with` does for `pane` when the system answers `answer` and opening a pane
    /// fails when `open_fails`: whether it reports access granted, and the URLs it tried.
    fn request(pane: &str, answer: Answer, open_fails: bool) -> (bool, Vec<String>) {
        let mut opened = Vec::new();
        let granted = request_with(
            pane,
            || answer,
            |url| {
                opened.push(url.to_owned());
                if open_fails {
                    anyhow::bail!("no settings app");
                }
                Ok(())
            },
        );
        (granted, opened)
    }

    const PANES: [&str; 3] = [
        ACCESSIBILITY_SETTINGS_URL,
        MICROPHONE_SETTINGS_URL,
        windows::settings::MICROPHONE_PAGE,
    ];

    #[test]
    fn a_granted_request_opens_nothing() {
        for pane in PANES {
            assert_eq!(request(pane, Answer::Granted, false), (true, vec![]));
            assert_eq!(request(pane, Answer::Granted, true), (true, vec![]));
        }
    }

    #[test]
    fn a_request_whose_prompt_shows_opens_nothing_and_waits_for_the_answer() {
        for pane in PANES {
            assert_eq!(request(pane, Answer::Prompted, false), (false, vec![]));
        }
    }

    #[test]
    fn a_request_without_a_prompt_opens_its_own_pane_once() {
        for pane in PANES {
            assert_eq!(
                request(pane, Answer::NoPrompt, false),
                (false, vec![pane.to_owned()])
            );
        }
    }

    #[test]
    fn a_pane_that_cannot_open_still_reports_access_not_granted() {
        for pane in PANES {
            assert_eq!(
                request(pane, Answer::NoPrompt, true),
                (false, vec![pane.to_owned()])
            );
        }
    }

    #[test]
    fn each_macos_permission_has_its_own_privacy_pane() {
        let panes = [
            (ACCESSIBILITY_SETTINGS_URL, "Privacy_Accessibility"),
            (MICROPHONE_SETTINGS_URL, "Privacy_Microphone"),
            (AUDIO_CAPTURE_SETTINGS_URL, "Privacy_AudioCapture"),
            (FILES_AND_FOLDERS_SETTINGS_URL, "Privacy_FilesAndFolders"),
        ];
        for (url, anchor) in panes {
            assert_eq!(
                url,
                format!("x-apple.systempreferences:com.apple.preference.security?{anchor}")
            );
        }
    }

    fn menu() -> Vec<TrayMenuItem> {
        vec![
            TrayMenuItem::Action {
                id: "settings".into(),
                title: "Settings…".into(),
            },
            TrayMenuItem::Separator,
            TrayMenuItem::Action {
                id: "quit".into(),
                title: "Quit Toolcrab".into(),
            },
        ]
    }

    #[test]
    fn only_macos_frames_panels() {
        let os = std::env::consts::OS;
        assert_eq!(SYSTEM_FRAMES_PANELS, os == "macos", "{os}");
    }

    #[test]
    fn best_size_picks_the_smallest_big_enough_one() {
        let sizes = [16, 32, 64, 128, 256];
        assert_eq!(best_size(&sizes, 48), Some(2));
        assert_eq!(best_size(&sizes, 64), Some(2), "exact size");
        assert_eq!(best_size(&sizes, 65), Some(3), "one above");
        assert_eq!(best_size(&sizes, 1), Some(0));
    }

    #[test]
    fn best_size_falls_back_to_the_largest() {
        assert_eq!(best_size(&[16, 32], 64), Some(1));
        assert_eq!(best_size(&[32, 16], 64), Some(0), "order does not matter");
    }

    #[test]
    fn best_size_of_no_sizes() {
        assert_eq!(best_size(&[], 64), None);
    }

    #[test]
    fn menu_choice_maps_positions_to_ids() {
        assert_eq!(menu_choice(&menu(), 0), Some("settings"));
        assert_eq!(menu_choice(&menu(), 2), Some("quit"));
    }

    #[test]
    fn separators_and_out_of_range_positions_choose_nothing() {
        assert_eq!(menu_choice(&menu(), 1), None, "separator");
        assert_eq!(menu_choice(&menu(), 3), None, "one past the end");
        assert_eq!(menu_choice(&menu(), -1), None, "negative tag");
        assert_eq!(menu_choice(&menu(), isize::MAX), None);
        assert_eq!(menu_choice(&[], 0), None, "empty menu");
    }

    mod thumbnail {
        use super::*;
        use std::cell::Cell;
        use std::path::Path;

        fn ok(pixels: u32) -> Result<Vec<u8>> {
            Ok(pixels.to_le_bytes().to_vec())
        }

        fn png_size(png: &[u8]) -> u32 {
            u32::from_le_bytes(png.try_into().unwrap())
        }

        #[test]
        fn a_missing_file_is_an_error_and_neither_step_runs() {
            let called = Cell::new(false);
            let step = |_| {
                called.set(true);
                ok(0)
            };
            let error = thumbnail_with(
                Path::new("/gone.pdf"),
                64.0,
                64.0,
                2.0,
                |_| false,
                step,
                step,
            )
            .unwrap_err();
            assert_eq!(error.to_string(), "/gone.pdf does not exist");
            assert!(!called.get());
        }

        #[test]
        fn a_preview_wins_and_the_type_icon_is_not_asked() {
            let png = thumbnail_with(
                Path::new("a.png"),
                64.0,
                32.0,
                2.0,
                |_| true,
                ok,
                |_| panic!("the type icon was asked for"),
            )
            .unwrap();
            assert_eq!(png_size(&png), 128, "the larger side × scale");
        }

        #[test]
        fn a_failed_preview_falls_back_to_the_type_icon() {
            let png = thumbnail_with(
                Path::new("a.bin"),
                16.0,
                48.0,
                1.0,
                |_| true,
                |_| anyhow::bail!("Quick Look: no thumbnail"),
                ok,
            )
            .unwrap();
            assert_eq!(png_size(&png), 48);
        }

        #[test]
        fn when_both_fail_the_type_icon_error_surfaces() {
            let error = thumbnail_with(
                Path::new("a.bin"),
                16.0,
                16.0,
                1.0,
                |_| true,
                |_| anyhow::bail!("Quick Look: no thumbnail"),
                |_| anyhow::bail!("the file icon has no bitmap"),
            )
            .unwrap_err();
            assert_eq!(error.to_string(), "the file icon has no bitmap");
        }

        #[test]
        fn the_pixel_size_is_rounded_for_a_non_integer_scale() {
            let size = |width: f64, height: f64, scale: f64| {
                let png = thumbnail_with(Path::new("a"), width, height, scale, |_| true, ok, ok);
                png_size(&png.unwrap())
            };
            assert_eq!(size(64.0, 64.0, 1.5), 96);
            assert_eq!(size(33.0, 10.0, 1.5), 50, "49.5 rounds up");
            assert_eq!(size(10.0, 33.0, 1.25), 41, "41.25 rounds down");
            assert_eq!(size(0.0, 0.0, 2.0), 0);
            assert_eq!(size(-5.0, -8.0, 2.0), 0, "a negative size saturates at 0");
        }
    }
}
