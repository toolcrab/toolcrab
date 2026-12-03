//! The notification-area icon. A hidden top-level window on the `toolcrab-tray` thread owns it
//! (a message-only window would miss `TaskbarCreated`, which Explorer broadcasts when it
//! restarts) and calls `on_event` from that thread. Dropping the tray closes the window, which
//! removes the icon and ends the thread.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;

use ::windows::Win32::Foundation::{ERROR_SUCCESS, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use ::windows::Win32::System::LibraryLoader::GetModuleHandleW;
use ::windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use ::windows::Win32::UI::HiDpi::GetSystemMetricsForDpi;
use ::windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION,
    NIN_SELECT, NINF_KEY, NOTIFY_ICON_MESSAGE, NOTIFYICON_VERSION_4, NOTIFYICONDATAW,
    NOTIFYICONIDENTIFIER, Shell_NotifyIconGetRect, Shell_NotifyIconW,
};
use ::windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIcon, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon,
    DestroyMenu, DestroyWindow, DispatchMessageW, GetMessageW, HICON, HMENU, MF_SEPARATOR,
    MF_STRING, MSG, PostMessageW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW,
    SM_CXSMICON, SetForegroundWindow, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    TrackPopupMenuEx, TranslateMessage, UnregisterClassW, WM_APP, WM_CLOSE, WM_CONTEXTMENU,
    WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_NULL, WM_SETTINGCHANGE, WNDCLASSW,
    WS_EX_TOOLWINDOW, WS_POPUP,
};
use ::windows::core::{PCWSTR, w};
use anyhow::{Context, Result, anyhow, bail};

use super::glyph::{self, Rgb};
use super::menu::{self, Entry};
use super::monitors::{pixel_rect, primary_dpi};
use super::screens::{self, point_from_word};
use crate::tray_mark::{self, PixelOrder};
use crate::{ScreenRect, Tray, TrayButton, TrayClick, TrayEvent, TrayMark, TrayMenuItem};

const CLASS: PCWSTR = w!("ToolcrabTray");
/// The message the shell sends the window about the icon.
const CALLBACK: u32 = WM_APP + 1;
/// Posted to the window with the new mark in `WPARAM` (`mark_word`).
const SET_MARK: u32 = WM_APP + 2;
const ICON_ID: u32 = 1;
const NIN_KEYSELECT: u32 = NIN_SELECT | NINF_KEY;
const TIP: &str = "Toolcrab";

pub(crate) fn tray_reports_clicks() -> bool {
    true
}

pub(crate) fn create_tray(
    menu: Vec<TrayMenuItem>,
    on_event: Box<dyn Fn(TrayEvent) + Send>,
) -> Result<Box<dyn Tray>> {
    let menu = Arc::new(Mutex::new(menu));
    let (started, start) = mpsc::sync_channel(1);
    let thread_menu = menu.clone();
    let thread = std::thread::Builder::new()
        .name("toolcrab-tray".into())
        .spawn(move || run(thread_menu, on_event, started))
        .context("cannot start the tray thread")?;
    match start.recv() {
        Ok(Ok(window)) => Ok(Box::new(WindowsTray {
            window,
            menu,
            thread: Some(thread),
        })),
        Ok(Err(error)) => {
            let _ = thread.join();
            Err(anyhow!(error))
        }
        Err(_) => {
            let _ = thread.join();
            bail!("the tray thread ended before it started")
        }
    }
}

/// The tray window's handle, which other threads may only post to and name the icon by.
#[derive(Clone, Copy)]
struct WindowId(isize);

impl WindowId {
    fn hwnd(self) -> HWND {
        HWND(self.0 as *mut _)
    }
}

struct WindowsTray {
    window: WindowId,
    menu: Arc<Mutex<Vec<TrayMenuItem>>>,
    thread: Option<JoinHandle<()>>,
}

impl Tray for WindowsTray {
    fn anchor(&self) -> Option<ScreenRect> {
        icon_frame(self.window.hwnd())
    }

    fn retitle(&self, menu: &[TrayMenuItem]) -> Result<()> {
        let mut items = self
            .menu
            .lock()
            .map_err(|_| anyhow!("the tray menu is gone"))?;
        if !crate::same_menu_layout(&items, menu) {
            bail!("the tray menu can only get new titles, not new items");
        }
        *items = menu.to_vec();
        Ok(())
    }

    fn set_marks(&self, marks: &[TrayMark]) {
        // SAFETY: posting to a window that may already be gone only fails.
        let _ = unsafe {
            PostMessageW(
                Some(self.window.hwnd()),
                SET_MARK,
                WPARAM(mark_word(marks.first().copied())),
                LPARAM(0),
            )
        };
    }
}

fn mark_word(mark: Option<TrayMark>) -> usize {
    match mark {
        None => 0,
        Some(TrayMark::Recording) => 1,
        Some(TrayMark::Awake) => 2,
        Some(TrayMark::Warning) => 3,
        Some(TrayMark::Error) => 4,
        Some(TrayMark::Info) => 5,
        Some(TrayMark::Timer(step)) => 6 + usize::from(step),
    }
}

fn mark_of_word(word: usize) -> Option<TrayMark> {
    match word {
        1 => Some(TrayMark::Recording),
        2 => Some(TrayMark::Awake),
        3 => Some(TrayMark::Warning),
        4 => Some(TrayMark::Error),
        5 => Some(TrayMark::Info),
        6..=261 => Some(TrayMark::Timer((word - 6) as u8)),
        _ => None,
    }
}

impl Drop for WindowsTray {
    fn drop(&mut self) {
        // SAFETY: posting to a window that may already be gone only fails.
        let _ = unsafe { PostMessageW(Some(self.window.hwnd()), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Makes the just shown panel `window` the foreground window, with the right the shell grants
/// on an icon click; showing it only activates it inside the app, which leaves the overflow
/// flyout open and the keys going there.
pub(crate) fn finish_panel(window: &dyn raw_window_handle::HasWindowHandle) -> Result<()> {
    let handle = window
        .window_handle()
        .map_err(|error| anyhow!("the window has no handle: {error}"))?;
    let raw_window_handle::RawWindowHandle::Win32(handle) = handle.as_raw() else {
        bail!("the panel is not a Win32 window");
    };
    let hwnd = HWND(handle.hwnd.get() as *mut _);
    // SAFETY: `hwnd` is the live window GPUI just created on this thread.
    if !unsafe { SetForegroundWindow(hwnd) }.as_bool() {
        bail!("Windows kept another window in the foreground");
    }
    Ok(())
}

/// The icon's frame in global points; `None` while the shell does not show it.
fn icon_frame(window: HWND) -> Option<ScreenRect> {
    let identifier = NOTIFYICONIDENTIFIER {
        cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
        hWnd: window,
        uID: ICON_ID,
        ..Default::default()
    };
    // SAFETY: `identifier` is a live, sized NOTIFYICONIDENTIFIER.
    let rect = unsafe { Shell_NotifyIconGetRect(&identifier) }.ok()?;
    Some(screens::to_global(pixel_rect(rect), primary_scale()))
}

fn primary_scale() -> f64 {
    screens::scale(primary_dpi())
}

/// The tray thread: creates the window and the icon, reports the window (or why there is none)
/// through `started`, then serves the window's messages until it is closed.
fn run(
    menu: Arc<Mutex<Vec<TrayMenuItem>>>,
    on_event: Box<dyn Fn(TrayEvent) + Send>,
    started: mpsc::SyncSender<std::result::Result<WindowId, String>>,
) {
    let window = match OwnedClass::register().and_then(|class| Ok((OwnedWindow::new()?, class))) {
        Ok(window) => window,
        Err(error) => {
            let _ = started.send(Err(format!("{error:#}")));
            return;
        }
    };
    let hwnd = window.0.0;
    // SAFETY: a plain registration of a message name.
    let taskbar_created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
    let state = Rc::new(State {
        hwnd,
        on_event,
        menu,
        taskbar_created,
        icon: RefCell::new(None),
        added: Cell::new(false),
        mark: Cell::new(None),
    });
    STATE.with_borrow_mut(|slot| *slot = Some(state.clone()));
    state.add();
    let _ = started.send(Ok(WindowId(hwnd.0 as isize)));
    drop(state);

    let mut message = MSG::default();
    // SAFETY: `message` is a live MSG; the loop ends on WM_QUIT (0) or an error (-1).
    while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {
        // SAFETY: `message` came from GetMessageW.
        unsafe {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    STATE.with_borrow_mut(Option::take);
    drop(window);
}

thread_local! {
    /// The tray window's state, on the tray thread.
    static STATE: RefCell<Option<Rc<State>>> = const { RefCell::new(None) };
}

/// How the glyph looks now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Look {
    colour: Rgb,
    side: u32,
    mark: Option<TrayMark>,
}

impl Look {
    fn now(mark: Option<TrayMark>) -> Self {
        let dpi = primary_dpi();
        // SAFETY: a plain query.
        let side = unsafe { GetSystemMetricsForDpi(SM_CXSMICON, dpi) };
        Self {
            colour: glyph::colour(system_uses_light_theme()),
            side: u32::try_from(side)
                .ok()
                .filter(|&side| side > 0)
                .unwrap_or_else(|| glyph::icon_side(dpi)),
            mark,
        }
    }
}

/// `SystemUsesLightTheme` from the user's theme settings; `None` when it is not set.
fn system_uses_light_theme() -> Option<u32> {
    let mut value = 0u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: `value` and `size` are live locals of the size the DWORD needs.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("SystemUsesLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut value).cast()),
            Some(&mut size),
        )
    };
    (status == ERROR_SUCCESS).then_some(value)
}

struct State {
    hwnd: HWND,
    on_event: Box<dyn Fn(TrayEvent) + Send>,
    menu: Arc<Mutex<Vec<TrayMenuItem>>>,
    taskbar_created: u32,
    icon: RefCell<Option<(Look, OwnedIcon)>>,
    /// Whether the shell has the icon.
    added: Cell<bool>,
    mark: Cell<Option<TrayMark>>,
}

impl State {
    /// Adds the icon (again, after Explorer restarted).
    fn add(&self) {
        let Some(icon) = self.refreshed_icon() else {
            log::error!("cannot draw the tray icon");
            return;
        };
        let mut data = self.data(icon);
        if !self.notify(NIM_ADD, &data) {
            log::warn!("the shell did not take the tray icon (yet)");
            return;
        }
        self.added.set(true);
        data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        self.notify(NIM_SETVERSION, &data);
    }

    /// Draws the icon again when the taskbar's theme or scale or the mark changed.
    fn restyle(&self) {
        let before = self.icon.borrow().as_ref().map(|(look, _)| *look);
        if before == Some(Look::now(self.mark.get())) {
            return;
        }
        if let Some(icon) = self.refreshed_icon()
            && self.added.get()
        {
            self.notify(NIM_MODIFY, &self.data(icon));
        }
    }

    /// The icon for the look now, drawn anew when the look changed.
    fn refreshed_icon(&self) -> Option<HICON> {
        let look = Look::now(self.mark.get());
        let mut slot = self.icon.borrow_mut();
        if slot.as_ref().is_none_or(|(drawn, _)| *drawn != look) {
            *slot = OwnedIcon::draw(look).map(|icon| (look, icon));
        }
        slot.as_ref().map(|(_, icon)| icon.0)
    }

    fn data(&self, icon: HICON) -> NOTIFYICONDATAW {
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: ICON_ID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP,
            uCallbackMessage: CALLBACK,
            hIcon: icon,
            ..Default::default()
        };
        for (slot, unit) in data.szTip.iter_mut().zip(TIP.encode_utf16()) {
            *slot = unit;
        }
        data
    }

    fn notify(&self, message: NOTIFY_ICON_MESSAGE, data: &NOTIFYICONDATAW) -> bool {
        // SAFETY: `data` is a live, sized NOTIFYICONDATAW.
        unsafe { Shell_NotifyIconW(message, data) }.as_bool()
    }

    fn remove(&self) {
        if self.added.replace(false) {
            self.notify(NIM_DELETE, &self.data(HICON::default()));
        }
    }

    fn clicked(&self, word: WPARAM) {
        let anchor = icon_frame(self.hwnd).unwrap_or_else(|| {
            let (x, y) = point_from_word(word.0);
            let at = screens::PixelRect {
                left: x,
                top: y,
                right: x,
                bottom: y,
            };
            screens::to_global(at, primary_scale())
        });
        (self.on_event)(TrayEvent::Click(TrayClick {
            button: TrayButton::Left,
            anchor: Some(anchor),
            point: None,
        }));
    }

    /// Shows the menu at the packed point `word` and reports the item chosen. Runs a modal loop
    /// that calls the window procedure again, so it holds no borrow while the menu is open.
    fn show_menu(&self, word: WPARAM) {
        let items = match self.menu.lock() {
            Ok(items) => items.clone(),
            Err(_) => return,
        };
        if items.is_empty() {
            self.clicked(word);
            return;
        }
        let Some(popup) = OwnedMenu::build(&menu::entries(&items)) else {
            return;
        };
        (self.on_event)(TrayEvent::MenuOpened);
        let (x, y) = point_from_word(word.0);
        let flags = TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON;
        // SAFETY: the documented tray-menu pattern: the owner comes forward so the menu closes
        // on a click elsewhere, and WM_NULL afterwards lets the next one open.
        let command = unsafe {
            let _ = SetForegroundWindow(self.hwnd);
            let command = TrackPopupMenuEx(popup.0, flags.0, x, y, self.hwnd, None);
            let _ = PostMessageW(Some(self.hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            command
        };
        if let Some(id) = menu::chosen(&items, command.0 as u32) {
            (self.on_event)(TrayEvent::Menu(id.to_owned()));
        }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        self.remove();
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let state = STATE.with_borrow(Clone::clone);
    if let Some(state) = state {
        match message {
            CALLBACK => {
                match (lparam.0 & 0xFFFF) as u32 {
                    NIN_SELECT | NIN_KEYSELECT => state.clicked(wparam),
                    WM_CONTEXTMENU => state.show_menu(wparam),
                    _ => {}
                }
                return LRESULT(0);
            }
            WM_SETTINGCHANGE | WM_DISPLAYCHANGE | WM_DPICHANGED => state.restyle(),
            SET_MARK => {
                state.mark.set(mark_of_word(wparam.0));
                state.restyle();
                return LRESULT(0);
            }
            WM_DESTROY => {
                state.remove();
                // SAFETY: ends this thread's message loop.
                unsafe { PostQuitMessage(0) };
                return LRESULT(0);
            }
            other if other != 0 && other == state.taskbar_created => {
                state.added.set(false);
                state.add();
                return LRESULT(0);
            }
            _ => {}
        }
    }
    // SAFETY: the default handling of a message this window got.
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

fn instance() -> Result<HINSTANCE> {
    // SAFETY: the handle of this program's own module.
    let module = unsafe { GetModuleHandleW(None) }.context("no module handle")?;
    Ok(module.into())
}

/// The tray window's class, unregistered when dropped.
struct OwnedClass;

impl OwnedClass {
    fn register() -> Result<Self> {
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance()?,
            lpszClassName: CLASS,
            ..Default::default()
        };
        // SAFETY: `class` names a static class name and a live window procedure.
        if unsafe { RegisterClassW(&class) } == 0 {
            bail!(
                "cannot register the tray window class: {}",
                ::windows::core::Error::from_thread()
            );
        }
        Ok(Self)
    }
}

impl Drop for OwnedClass {
    fn drop(&mut self) {
        // SAFETY: its windows are destroyed by now.
        let _ = unsafe { UnregisterClassW(CLASS, instance().ok()) };
    }
}

/// The hidden tray window, destroyed when dropped (if it is not already).
struct OwnedWindow(HWND);

impl OwnedWindow {
    fn new() -> Result<Self> {
        // SAFETY: the class is registered on this thread; the window is never shown.
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                CLASS,
                w!("Toolcrab"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance()?),
                None,
            )
        }
        .context("cannot create the tray window")?;
        Ok(Self(hwnd))
    }
}

impl Drop for OwnedWindow {
    fn drop(&mut self) {
        // SAFETY: fails harmlessly when the window was already destroyed.
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

/// An icon handle, destroyed when dropped.
struct OwnedIcon(HICON);

impl OwnedIcon {
    fn draw(look: Look) -> Option<Self> {
        let side = look.side;
        let colour = tray_mark::marked(
            &glyph::bgra(&glyph::mask(side), look.colour),
            side,
            PixelOrder::Bgra,
            look.mark,
        );
        // A clear AND mask: the colour bitmap's alpha says what shows.
        let mask = vec![0u8; (side.div_ceil(16) * 2 * side) as usize];
        let side = i32::try_from(side).ok()?;
        // SAFETY: both bitmaps hold `side` rows of the sizes CreateIcon reads.
        let icon =
            unsafe { CreateIcon(None, side, side, 1, 32, mask.as_ptr(), colour.as_ptr()) }.ok()?;
        Some(Self(icon))
    }
}

impl Drop for OwnedIcon {
    fn drop(&mut self) {
        // SAFETY: this icon was created by CreateIcon and is no longer in the shell.
        let _ = unsafe { DestroyIcon(self.0) };
    }
}

/// A popup menu, destroyed when dropped.
struct OwnedMenu(HMENU);

impl OwnedMenu {
    fn build(entries: &[Entry]) -> Option<Self> {
        // SAFETY: a new, empty menu owned by the returned value.
        let menu = Self(unsafe { CreatePopupMenu() }.ok()?);
        for entry in entries {
            // SAFETY: `label` outlives the call, which copies it.
            let appended = match entry {
                Entry::Separator => unsafe { AppendMenuW(menu.0, MF_SEPARATOR, 0, PCWSTR::null()) },
                Entry::Item { command, label } => {
                    let label = ::windows::core::HSTRING::from(label.as_str());
                    unsafe { AppendMenuW(menu.0, MF_STRING, *command as usize, &label) }
                }
            };
            appended.ok()?;
        }
        Some(menu)
    }
}

impl Drop for OwnedMenu {
    fn drop(&mut self) {
        // SAFETY: the menu is closed by the time it is dropped.
        let _ = unsafe { DestroyMenu(self.0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mark_survives_the_trip_through_the_message_word() {
        let marks = [
            None,
            Some(TrayMark::Recording),
            Some(TrayMark::Awake),
            Some(TrayMark::Warning),
            Some(TrayMark::Error),
            Some(TrayMark::Info),
            Some(TrayMark::Timer(0)),
            Some(TrayMark::Timer(24)),
            Some(TrayMark::Timer(u8::MAX)),
        ];
        for mark in marks {
            assert_eq!(mark_of_word(mark_word(mark)), mark);
        }
        assert_eq!(mark_of_word(262), None, "an unknown word shows no mark");
        assert_eq!(mark_of_word(usize::MAX), None);
    }
}
