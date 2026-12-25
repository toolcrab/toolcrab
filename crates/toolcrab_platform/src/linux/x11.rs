//! X11 backend, also used under XWayland: the displays (RandR monitors, `_NET_WORKAREA`), the
//! popover's window made a panel, the island's overlay window placed and its input shaped, the
//! end of a launch sequence, the process of the active window and the keyboard mapping, each
//! through its own short x11rb connection, except the overlay calls, which keep one on the UI
//! thread; screen changes and window switches through a watcher's own one.

use anyhow::{Context, Result, bail};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use x11rb::connection::Connection;
use x11rb::properties::{WmSizeHints, WmSizeHintsSpecification};
use x11rb::protocol::Event;
use x11rb::protocol::randr::{ConnectionExt as _, NotifyMask};
use x11rb::protocol::shape;
use x11rb::protocol::xfixes::ConnectionExt as _;
use x11rb::protocol::xproto::{
    AtomEnum, ChangeWindowAttributesAux, ClientMessageEvent, ConfigureWindowAux,
    ConnectionExt as _, CreateWindowAux, EventMask, PropMode, Rectangle, StackMode, Window,
    WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::{COPY_DEPTH_FROM_PARENT, COPY_FROM_PARENT};

use super::screens::{self, Monitor, PixelRect};
use super::startup;
use crate::{Display, LocalRect, ScreenRect, ScreenWatch};

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        _NET_WORKAREA,
        _NET_WM_STATE,
        _NET_WM_STATE_ABOVE,
        _NET_WM_STATE_SKIP_TASKBAR,
        _NET_WM_STATE_SKIP_PAGER,
        _NET_ACTIVE_WINDOW,
        _MOTIF_WM_HINTS,
        WM_STATE,
        _NET_WM_USER_TIME,
        _NET_STARTUP_INFO_BEGIN,
        _NET_STARTUP_INFO,
        _TOOLCRAB_TIME,
    }
}

x11rb::atom_manager! {
    FocusAtoms: FocusAtomsCookie {
        _NET_ACTIVE_WINDOW,
        _NET_CLIENT_LIST_STACKING,
        _NET_WM_PID,
    }
}

/// How long `finish_panel` waits for the server's time and for the window manager to take the
/// new window on, each.
const MANAGE_WAIT: std::time::Duration = std::time::Duration::from_millis(500);

/// `_NET_WM_STATE` client message action.
const STATE_ADD: u32 = 1;
/// `_NET_ACTIVE_WINDOW` source: a pager, which window managers obey without focus-stealing checks.
const SOURCE_PAGER: u32 = 2;
/// `_MOTIF_WM_HINTS`: the decorations field is set, and it asks for none.
const NO_DECORATIONS: [u32; 5] = [1 << 1, 0, 0, 0, 0];

struct Screen {
    conn: RustConnection,
    root: Window,
    atoms: Atoms,
    monitors: Vec<Monitor>,
    scale: f64,
}

fn connect() -> Result<Screen> {
    let (conn, number) = x11rb::connect(None).context("no X11 display")?;
    let setup_screen = &conn.setup().roots[number];
    let root = setup_screen.root;
    let whole = screens::root_monitor(
        setup_screen.width_in_pixels,
        setup_screen.height_in_pixels,
        setup_screen.width_in_millimeters,
        setup_screen.height_in_millimeters,
    );
    let atoms = Atoms::new(&conn)?.reply()?;
    let mut monitors = randr_monitors(&conn, root).unwrap_or_else(|error| {
        log::warn!("no RandR monitors, using the whole screen: {error:#}");
        Vec::new()
    });
    if monitors.is_empty() {
        monitors.push(whole);
    }
    let xft_dpi = x11rb::resource_manager::new_from_default(&conn)
        .ok()
        .and_then(|database| {
            database
                .get_value::<f32>("Xft.dpi", "Xft.dpi")
                .ok()
                .flatten()
        });
    let env = std::env::var("GPUI_X11_SCALE_FACTOR").ok();
    let scale = screens::gpui_scale(env.as_deref(), xft_dpi, &monitors);
    Ok(Screen {
        conn,
        root,
        atoms,
        monitors,
        scale,
    })
}

/// The active RandR 1.5 monitors; an error where the server lacks `GetMonitors`.
fn randr_monitors(conn: &RustConnection, root: Window) -> Result<Vec<Monitor>> {
    let reply = conn
        .randr_get_monitors(root, true)?
        .reply()
        .context("RandR monitors")?;
    Ok(reply
        .monitors
        .into_iter()
        .map(|monitor| Monitor {
            id: monitor.name,
            rect: PixelRect {
                x: i32::from(monitor.x),
                y: i32::from(monitor.y),
                width: u32::from(monitor.width),
                height: u32::from(monitor.height),
            },
            width_mm: monitor.width_in_millimeters,
            height_mm: monitor.height_in_millimeters,
            primary: monitor.primary,
        })
        .collect())
}

/// Every monitor as a display, the primary one first; empty when the X server cannot be asked.
pub(crate) fn displays() -> Vec<Display> {
    match connect().and_then(|screen| {
        let workarea = workarea(&screen)?;
        Ok(screens::displays_from(
            &screen.monitors,
            workarea,
            screen.scale,
        ))
    }) {
        Ok(displays) => displays,
        Err(error) => {
            log::error!("cannot read the displays: {error:#}");
            Vec::new()
        }
    }
}

/// The pointer in the points of `displays`. Right only in an X11 session (`x11_knows_pointer`):
/// XWayland gives the last place it had over an X window.
pub(crate) fn pointer_position() -> Option<(f64, f64)> {
    let screen = connect().ok()?;
    let pointer = screen.conn.query_pointer(screen.root).ok()?.reply().ok()?;
    let point = |pixels: i16| f64::from(pixels) / screen.scale;
    Some((point(pointer.root_x), point(pointer.root_y)))
}

/// The first desktop's work area (`_NET_WORKAREA`), if the window manager sets one.
fn workarea(screen: &Screen) -> Result<Option<PixelRect>> {
    let reply = screen
        .conn
        .get_property(
            false,
            screen.root,
            screen.atoms._NET_WORKAREA,
            AtomEnum::CARDINAL,
            0,
            4,
        )?
        .reply()?;
    let values: Vec<u32> = reply.value32().map(Iterator::collect).unwrap_or_default();
    Ok(match values[..] {
        [x, y, width, height] => Some(PixelRect {
            x: x as i32,
            y: y as i32,
            width,
            height,
        }),
        _ => None,
    })
}

/// Makes the managed `window` a panel at `frame` (global points): no decorations, its place
/// asked for by the user (so the window manager keeps it), above other windows, out of the
/// taskbar and the pager, and active.
pub(crate) fn finish_panel(window: &dyn HasWindowHandle, frame: ScreenRect) -> Result<()> {
    let id = x_window(window)?;
    let screen = connect()?;
    let conn = &screen.conn;
    let atoms = &screen.atoms;
    let place = screens::pixels(frame, screen.scale);
    let (width, height) = (place.width as i32, place.height as i32);

    conn.change_property32(
        PropMode::REPLACE,
        id,
        atoms._MOTIF_WM_HINTS,
        atoms._MOTIF_WM_HINTS,
        &NO_DECORATIONS,
    )?;
    let mut hints = WmSizeHints::get_normal_hints(conn, id)?
        .reply()
        .ok()
        .flatten()
        .unwrap_or_default();
    hints.position = Some((WmSizeHintsSpecification::UserSpecified, place.x, place.y));
    hints.size = Some((WmSizeHintsSpecification::UserSpecified, width, height));
    hints.set_normal_hints(conn, id)?;
    let states = [
        atoms._NET_WM_STATE_ABOVE,
        atoms._NET_WM_STATE_SKIP_TASKBAR,
        atoms._NET_WM_STATE_SKIP_PAGER,
    ];
    // Read by the window manager if it has not managed the window yet; the messages below
    // change it if it has.
    conn.change_property32(
        PropMode::REPLACE,
        id,
        atoms._NET_WM_STATE,
        AtomEnum::ATOM,
        &states,
    )?;
    // The size too: a window that loses its title bar after mapping keeps its outer size.
    let place_and_size = ConfigureWindowAux::new()
        .x(place.x)
        .y(place.y)
        .width(place.width)
        .height(place.height);
    conn.configure_window(id, &place_and_size)?;
    // A user time newer than the focused window's lets the window manager focus this one
    // when it shows it (after its first frame), instead of giving focus back.
    let now = server_time(conn, id, atoms._TOOLCRAB_TIME).unwrap_or_else(|error| {
        log::warn!("no X server time, using CurrentTime: {error:#}");
        x11rb::CURRENT_TIME
    });
    conn.change_property32(
        PropMode::REPLACE,
        id,
        atoms._NET_WM_USER_TIME,
        AtomEnum::CARDINAL,
        &[now],
    )?;
    // A window manager ignores messages about a window it has not taken on yet.
    wait_until_managed(conn, id, atoms.WM_STATE)?;
    let to_root = |kind, data: [u32; 5]| {
        let message = ClientMessageEvent::new(32, id, kind, data);
        conn.send_event(
            false,
            screen.root,
            EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
            message,
        )
    };
    to_root(
        atoms._NET_WM_STATE,
        [STATE_ADD, states[0], states[1], SOURCE_PAGER, 0],
    )?;
    to_root(
        atoms._NET_WM_STATE,
        [STATE_ADD, states[2], 0, SOURCE_PAGER, 0],
    )?;
    to_root(atoms._NET_ACTIVE_WINDOW, [SOURCE_PAGER, now, 0, 0, 0])?;
    conn.sync().context("X11 panel requests")?;
    Ok(())
}

/// Places the override-redirect `window` at `frame` (global points), above every other window.
pub(crate) fn set_overlay_frame(window: &dyn HasWindowHandle, frame: ScreenRect) -> Result<()> {
    let id = x_window(window)?;
    with_overlay(|overlay| {
        let screen = &overlay.screen;
        let place = screens::pixels(frame, screen.scale);
        let aux = ConfigureWindowAux::new()
            .x(place.x)
            .y(place.y)
            .width(place.width)
            .height(place.height)
            .stack_mode(StackMode::ABOVE);
        screen.conn.configure_window(id, &aux)?;
        screen.conn.flush().context("X11 overlay frame")?;
        Ok(())
    })
}

/// Shapes `window`'s input (XFIXES) to `zone`, window-local points: the pointer passes through
/// everywhere else, and through all of it for `None`.
pub(crate) fn set_input_zone(window: &dyn HasWindowHandle, zone: Option<LocalRect>) -> Result<()> {
    let id = x_window(window)?;
    with_overlay(|overlay| {
        let conn = &overlay.screen.conn;
        let size = conn.get_geometry(id)?.reply()?;
        let rectangles: Vec<Rectangle> = screens::input_rect(
            zone,
            u32::from(size.width),
            u32::from(size.height),
            overlay.screen.scale,
        )
        .map(|rect| Rectangle {
            x: rect.x as i16,
            y: rect.y as i16,
            width: rect.width as u16,
            height: rect.height as u16,
        })
        .into_iter()
        .collect();
        if !overlay.xfixes {
            conn.xfixes_query_version(5, 0)?.reply()?;
            overlay.xfixes = true;
        }
        let region = conn.generate_id()?;
        conn.xfixes_create_region(region, &rectangles)?;
        conn.xfixes_set_window_shape_region(id, shape::SK::INPUT, 0, 0, region)?;
        conn.xfixes_destroy_region(region)?;
        conn.flush().context("X11 input shape")?;
        Ok(())
    })
}

/// The connection the overlay calls keep on the UI thread: opening one costs about seven round
/// trips, and the island reshapes its input while it scrolls.
struct Overlay {
    screen: Screen,
    /// XFIXES' version is negotiated on this connection.
    xfixes: bool,
}

thread_local! {
    static OVERLAY: std::cell::RefCell<Option<Overlay>> = const { std::cell::RefCell::new(None) };
}

/// Set by the screen watch: the kept overlay connection's scale may be out of date.
static OVERLAY_STALE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Runs `call` on the kept overlay connection, opened when there is none or the screens
/// changed. A failure drops it; a kept one that failed gets one more try on a new one.
fn with_overlay<T>(call: impl Fn(&mut Overlay) -> Result<T>) -> Result<T> {
    OVERLAY.with_borrow_mut(|kept| {
        if OVERLAY_STALE.swap(false, std::sync::atomic::Ordering::Relaxed) {
            *kept = None;
        }
        let reused = kept.is_some();
        match run_overlay(kept, &call) {
            Err(_) if reused => run_overlay(kept, &call),
            result => result,
        }
    })
}

fn run_overlay<T>(
    kept: &mut Option<Overlay>,
    call: &impl Fn(&mut Overlay) -> Result<T>,
) -> Result<T> {
    let mut overlay = match kept.take() {
        Some(overlay) => overlay,
        None => Overlay {
            screen: connect()?,
            xfixes: false,
        },
    };
    // Errors of earlier requests that nobody waited for; dropped as before, when each call's
    // connection closed with them unread.
    while let Ok(Some(_)) = overlay.screen.conn.poll_for_event() {}
    let result = call(&mut overlay);
    if result.is_ok() {
        *kept = Some(overlay);
    }
    result
}

/// `window`'s place, size and override-redirect flag as one line.
pub(crate) fn overlay_debug(window: &dyn HasWindowHandle) -> Result<String> {
    let id = x_window(window)?;
    let (conn, _) = x11rb::connect(None).context("no X11 display")?;
    let geometry = conn.get_geometry(id)?.reply()?;
    let attributes = conn.get_window_attributes(id)?.reply()?;
    Ok(format!(
        "X11 window {id:#x} at {},{} size {}×{} px, override-redirect {}, mapped {:?}",
        geometry.x,
        geometry.y,
        geometry.width,
        geometry.height,
        attributes.override_redirect,
        attributes.map_state,
    ))
}

x11rb::atom_manager! {
    RootAtoms: RootAtomsCookie {
        _NET_WORKAREA,
        _NET_CLIENT_LIST_STACKING,
        _NET_ACTIVE_WINDOW,
    }
}

type OnSwitch = std::sync::Arc<std::sync::Mutex<Option<Box<dyn Fn() + Send>>>>;

struct X11ScreenWatch {
    conn: std::sync::Arc<RustConnection>,
    /// The watcher's own window; destroying it ends the watcher thread.
    stop: Window,
    on_switch: OnSwitch,
}

impl ScreenWatch for X11ScreenWatch {
    fn watch_window_switches(&mut self, on_switch: Box<dyn Fn() + Send>) -> Result<()> {
        *self
            .on_switch
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(on_switch);
        Ok(())
    }
}

impl Drop for X11ScreenWatch {
    fn drop(&mut self) {
        let _ = self.conn.destroy_window(self.stop);
        let _ = self.conn.flush();
    }
}

/// Calls `on_change` on a watcher thread when RandR reports a change of the screen, its
/// outputs or CRTCs, or the window manager changes `_NET_WORKAREA`; window switches from the
/// same root property changes. Dropping the result stops it.
pub(crate) fn watch_screens(on_change: Box<dyn Fn() + Send>) -> Result<Box<dyn ScreenWatch>> {
    let (conn, number) = x11rb::connect(None).context("no X11 display")?;
    let root = conn.setup().roots[number].root;
    let atoms = RootAtoms::new(&conn)?.reply().context("root atoms")?;
    let stop = conn.generate_id()?;
    conn.create_window(
        COPY_DEPTH_FROM_PARENT,
        stop,
        root,
        -100,
        -100,
        1,
        1,
        0,
        WindowClass::INPUT_ONLY,
        COPY_FROM_PARENT,
        &CreateWindowAux::new()
            .override_redirect(1)
            .event_mask(EventMask::STRUCTURE_NOTIFY),
    )?;
    conn.randr_select_input(
        root,
        NotifyMask::SCREEN_CHANGE | NotifyMask::OUTPUT_CHANGE | NotifyMask::CRTC_CHANGE,
    )?;
    conn.change_window_attributes(
        root,
        &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE),
    )?;
    conn.sync().context("X11 screen watch")?;
    let conn = std::sync::Arc::new(conn);
    let watcher = conn.clone();
    let on_switch = OnSwitch::default();
    let switched = on_switch.clone();
    let switch_atoms = [atoms._NET_CLIENT_LIST_STACKING, atoms._NET_ACTIVE_WINDOW];
    std::thread::Builder::new()
        .name("toolcrab-screens".into())
        .spawn(move || {
            loop {
                match watcher.wait_for_event() {
                    Ok(Event::DestroyNotify(event)) if event.window == stop => return,
                    Ok(Event::RandrScreenChangeNotify(_) | Event::RandrNotify(_)) => {
                        OVERLAY_STALE.store(true, std::sync::atomic::Ordering::Relaxed);
                        on_change()
                    }
                    Ok(Event::PropertyNotify(event))
                        if event.atom == u32::from(AtomEnum::RESOURCE_MANAGER) =>
                    {
                        OVERLAY_STALE.store(true, std::sync::atomic::Ordering::Relaxed);
                    }
                    Ok(Event::PropertyNotify(event)) if event.atom == atoms._NET_WORKAREA => {
                        on_change()
                    }
                    Ok(Event::PropertyNotify(event)) if switch_atoms.contains(&event.atom) => {
                        let slot = switched
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        if let Some(on_switch) = slot.as_ref() {
                            on_switch();
                        }
                    }
                    Ok(_) => {}
                    Err(error) => {
                        log::error!("the screen watch ended: {error}");
                        return;
                    }
                }
            }
        })
        .context("the screen watch thread")?;
    Ok(Box::new(X11ScreenWatch {
        conn,
        stop,
        on_switch,
    }))
}

/// Broadcasts the startup-notification `remove` message for the sequence `id` to the window
/// manager, from a window made for it, as the spec asks.
pub(crate) fn end_startup(id: &str) -> Result<()> {
    let screen = connect()?;
    let conn = &screen.conn;
    let sender = conn.generate_id()?;
    let unseen = CreateWindowAux::new().override_redirect(1);
    conn.create_window(
        COPY_DEPTH_FROM_PARENT,
        sender,
        screen.root,
        -100,
        -100,
        1,
        1,
        0,
        WindowClass::INPUT_ONLY,
        COPY_FROM_PARENT,
        &unseen,
    )?;
    let chunks = startup::remove_message(id);
    for (index, chunk) in chunks.into_iter().enumerate() {
        let kind = if index == 0 {
            screen.atoms._NET_STARTUP_INFO_BEGIN
        } else {
            screen.atoms._NET_STARTUP_INFO
        };
        let message = ClientMessageEvent::new(8, sender, kind, chunk);
        conn.send_event(false, screen.root, EventMask::PROPERTY_CHANGE, message)?;
    }
    conn.destroy_window(sender)?;
    conn.sync().context("X11 startup notification")?;
    Ok(())
}

/// The X server's time now, read from the property change it reports for `atom` on `id`; an
/// error on an X error or when no report comes within `MANAGE_WAIT`.
fn server_time(conn: &RustConnection, id: Window, atom: u32) -> Result<u32> {
    let watch = ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE);
    conn.change_window_attributes(id, &watch)?;
    conn.change_property8(PropMode::APPEND, id, atom, AtomEnum::STRING, &[])?;
    conn.flush()?;
    let start = std::time::Instant::now();
    while start.elapsed() < MANAGE_WAIT {
        match conn.poll_for_event()? {
            Some(Event::PropertyNotify(event)) if event.window == id && event.atom == atom => {
                return Ok(event.time);
            }
            Some(Event::Error(error)) => bail!("X11 error: {error:?}"),
            Some(_) => {}
            None => std::thread::sleep(std::time::Duration::from_millis(5)),
        }
    }
    bail!("no property change within {MANAGE_WAIT:?}")
}

/// Waits up to `MANAGE_WAIT` until the window manager has set `WM_STATE` on `id`.
fn wait_until_managed(conn: &RustConnection, id: Window, wm_state: u32) -> Result<()> {
    let start = std::time::Instant::now();
    while start.elapsed() < MANAGE_WAIT {
        let reply = conn
            .get_property(false, id, wm_state, AtomEnum::ANY, 0, 1)?
            .reply()?;
        if reply.type_ != u32::from(AtomEnum::NONE) {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    Ok(())
}

fn x_window(window: &dyn HasWindowHandle) -> Result<Window> {
    match window.window_handle()?.as_raw() {
        RawWindowHandle::Xcb(handle) => Ok(handle.window.get()),
        RawWindowHandle::Xlib(handle) => Ok(handle.window as Window),
        other => bail!("not an X11 window: {other:?}"),
    }
}

/// The process (`_NET_WM_PID`) of the window the root's `_NET_ACTIVE_WINDOW` names; `None` when
/// no window is active (under XWayland: a Wayland app has the focus) or it names no process.
pub(crate) fn active_window_pid() -> Result<Option<u32>> {
    let (conn, number) = x11rb::connect(None).context("no X11 display")?;
    let root = conn.setup().roots[number].root;
    let atoms = FocusAtoms::new(&conn)?.reply()?;
    let first = |window: Window, atom: u32, kind: AtomEnum| -> Result<Option<u32>> {
        let reply = conn
            .get_property(false, window, atom, kind, 0, 1)?
            .reply()?;
        Ok(reply.value32().and_then(|mut values| values.next()))
    };
    let Some(active) = first(root, atoms._NET_ACTIVE_WINDOW, AtomEnum::WINDOW)?
        .filter(|window| *window != x11rb::NONE)
    else {
        return Ok(None);
    };
    // The window may be gone by now; then it is no one's.
    Ok(first(active, atoms._NET_WM_PID, AtomEnum::CARDINAL).unwrap_or(None))
}

/// The windows the window manager manages (`_NET_CLIENT_LIST_STACKING`), topmost first, each
/// with its process (`_NET_WM_PID`) when it names one.
pub(crate) fn client_windows() -> Result<Vec<(Window, Option<u32>)>> {
    let (conn, number) = x11rb::connect(None).context("no X11 display")?;
    let root = conn.setup().roots[number].root;
    let atoms = FocusAtoms::new(&conn)?.reply()?;
    let stacking = conn
        .get_property(
            false,
            root,
            atoms._NET_CLIENT_LIST_STACKING,
            AtomEnum::WINDOW,
            0,
            u32::MAX,
        )?
        .reply()?;
    let windows: Vec<Window> = stacking
        .value32()
        .map(Iterator::collect)
        .unwrap_or_default();
    let pid = |window: Window| -> Option<u32> {
        let reply = conn
            .get_property(false, window, atoms._NET_WM_PID, AtomEnum::CARDINAL, 0, 1)
            .ok()?
            .reply()
            .ok()?;
        reply.value32().and_then(|mut values| values.next())
    };
    Ok(windows
        .into_iter()
        .rev()
        .map(|window| (window, pid(window)))
        .collect())
}

/// Asks the window manager to activate `window`, as a pager does, which focus-stealing checks
/// let through.
pub(crate) fn activate_window(window: Window) -> Result<()> {
    let (conn, number) = x11rb::connect(None).context("no X11 display")?;
    let root = conn.setup().roots[number].root;
    let atoms = FocusAtoms::new(&conn)?.reply()?;
    let message = ClientMessageEvent::new(
        32,
        window,
        atoms._NET_ACTIVE_WINDOW,
        [SOURCE_PAGER, x11rb::CURRENT_TIME, 0, 0, 0],
    );
    conn.send_event(
        false,
        root,
        EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
        message,
    )?;
    conn.sync().context("X11 activation")?;
    Ok(())
}

/// The core keyboard mapping: the first keycode, the keysyms per keycode and the keysyms of
/// every keycode from the first to the last, in order.
pub(crate) fn keyboard_mapping() -> Result<(u8, u8, Vec<u32>)> {
    let (conn, _) = x11rb::connect(None).context("no X11 display")?;
    let (min, max) = (conn.setup().min_keycode, conn.setup().max_keycode);
    let reply = conn
        .get_keyboard_mapping(min, max.saturating_sub(min).saturating_add(1))?
        .reply()?;
    Ok((min, reply.keysyms_per_keycode, reply.keysyms))
}
