//! The tray icon as a StatusNotifierItem (`ksni`), shown by the desktop's StatusNotifierWatcher
//! (KDE, or GNOME's AppIndicator extension). ksni serves it from its own thread, which calls
//! `on_event`. No host tells the icon's frame, only the click's point; GNOME opens the menu on
//! a single click and activates the item on a double or middle click.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use ksni::blocking::TrayMethods;

use crate::tray_mark::{self, PixelOrder};
use crate::{ScreenRect, Support, Tray, TrayButton, TrayClick, TrayEvent, TrayMark, TrayMenuItem};

/// The well-known bus name of the watcher that shows StatusNotifierItems.
const WATCHER: &str = "org.kde.StatusNotifierWatcher";

/// The white wrench-and-screwdriver glyph as ARGB32 pixels in network byte order
/// (`scripts/make-icon.sh`).
const ICON_32: &[u8] = include_bytes!("tray-32.argb");
const ICON_64: &[u8] = include_bytes!("tray-64.argb");

/// How long start-up waits for the session bus to say what this session offers.
pub(super) const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// Whether this session can show a tray icon: a StatusNotifierWatcher owns its name on the
/// session bus, or the screen is locked (GNOME stops every extension, the AppIndicator one
/// with them, until the unlock; the icon registers once the watcher is back). Says in one line
/// why there is none; a watcher that comes later offers the tray then (`await_watcher`).
pub(super) fn support_on(connection: &zbus::blocking::Connection) -> Support {
    let watcher = watcher_present(connection);
    let locked = matches!(watcher, Ok(false)) && screen_locked();
    let support = support_from(&watcher, locked);
    if support == Support::Absent {
        match watcher {
            Err(error) => log::warn!("no tray icon: cannot ask for {WATCHER}: {error}"),
            Ok(_) => {
                log::warn!(
                    "no tray icon for now: no {WATCHER} on the session bus (on GNOME: the \
                     AppIndicator extension is off)"
                );
                await_watcher();
            }
        }
    }
    support
}

/// Offers the tray once a StatusNotifierWatcher takes its name: a panel that starts after
/// Toolcrab at login (XFCE, waybar), or GNOME's extension turned on later. One thread per
/// process, idle until then.
fn await_watcher() {
    static AWAITING: AtomicBool = AtomicBool::new(false);
    if AWAITING.swap(true, Ordering::SeqCst) {
        return;
    }
    let wait = || -> zbus::Result<()> {
        let connection = zbus::blocking::Connection::session()?;
        let rule = zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .sender("org.freedesktop.DBus")?
            .interface("org.freedesktop.DBus")?
            .member("NameOwnerChanged")?
            .arg(0, WATCHER)?
            .build();
        let changes = zbus::blocking::MessageIterator::for_match_rule(rule, &connection, None)?;
        // Subscribed first, so a watcher that started since the probe is not missed.
        if watcher_present(&connection)? {
            return Ok(());
        }
        for message in changes.flatten() {
            let (_, _, new_owner): (String, String, String) = message.body().deserialize()?;
            if !new_owner.is_empty() {
                return Ok(());
            }
        }
        Err(zbus::Error::Failure("the session bus closed".into()))
    };
    let spawned = std::thread::Builder::new()
        .name("toolcrab-tray-watcher".into())
        .spawn(move || match wait() {
            Ok(()) => {
                log::info!("{WATCHER} appeared: the tray icon is offered now");
                let tray = super::BusSupport {
                    tray: Support::Available,
                    ..super::BusSupport::NONE
                };
                crate::capabilities::update_capabilities(|found| tray.apply(found));
            }
            Err(error) => log::warn!("no longer waiting for {WATCHER}: {error}"),
        });
    if let Err(error) = spawned {
        log::warn!("cannot wait for {WATCHER}: {error}");
    }
}

/// `Available` when the watcher was found, or is missing while the screen is `locked`; a failed
/// call means no tray.
fn support_from(watcher: &zbus::Result<bool>, locked: bool) -> Support {
    match watcher {
        Ok(true) => Support::Available,
        Ok(false) if locked => Support::Available,
        Ok(false) | Err(_) => Support::Absent,
    }
}

/// Whether logind says the user's graphical session is locked. Asked through the user's
/// display session, not `session/auto`, which is the caller's own (an ssh one, say).
fn screen_locked() -> bool {
    let locked = || -> zbus::Result<bool> {
        let system = zbus::blocking::Connection::system()?;
        let get = |path: &str, interface: &'static str, name: &str| {
            let properties = zbus::blocking::fdo::PropertiesProxy::builder(&system)
                .destination(LOGIND)?
                .path(path.to_string())?
                .build()?;
            let interface = zbus::names::InterfaceName::from_static_str(interface)?;
            Ok::<_, zbus::Error>(properties.get(interface, name)?)
        };
        let (_, session): (String, zbus::zvariant::OwnedObjectPath) = get(
            "/org/freedesktop/login1/user/self",
            "org.freedesktop.login1.User",
            "Display",
        )?
        .try_into()?;
        Ok(bool::try_from(get(
            session.as_str(),
            "org.freedesktop.login1.Session",
            "LockedHint",
        )?)?)
    };
    locked().unwrap_or(false)
}

const LOGIND: &str = "org.freedesktop.login1";

/// `probe`'s result when it finishes within `timeout`, else `None`. It runs on its own thread,
/// which is left behind if it never finishes: the bus handshake has no timeout of its own.
pub(super) fn within<T: Send + 'static>(
    timeout: Duration,
    probe: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    let (sender, result) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("bus probe".into())
        .spawn(move || {
            let _ = sender.send(probe());
        })
        .ok()?;
    result.recv_timeout(timeout).ok()
}

fn watcher_present(connection: &zbus::blocking::Connection) -> zbus::Result<bool> {
    let bus = zbus::blocking::fdo::DBusProxy::new(connection)?;
    let name = zbus::names::BusName::try_from(WATCHER)?;
    Ok(bus.name_has_owner(name)?)
}

/// What ksni serves: the menu and the callback its items and clicks report to.
struct Item {
    menu: Vec<TrayMenuItem>,
    on_event: Box<dyn Fn(TrayEvent) + Send>,
    mark: Option<TrayMark>,
}

impl ksni::Tray for Item {
    fn id(&self) -> String {
        "toolcrab".into()
    }

    fn title(&self) -> String {
        "Toolcrab".into()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        [(32, ICON_32), (64, ICON_64)]
            .into_iter()
            .map(|(size, data)| ksni::Icon {
                width: size,
                height: size,
                data: tray_mark::marked(data, size as u32, PixelOrder::Argb, self.mark),
            })
            .collect()
    }

    fn activate(&mut self, x: i32, y: i32) {
        self.clicked(x, y);
    }

    fn secondary_activate(&mut self, x: i32, y: i32) {
        self.clicked(x, y);
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        sni_menu(&self.menu)
    }

    // The host's `AboutToShow(0)`; it also sends one when it first loads the menu.
    fn menu_about_to_show(&mut self) {
        (self.on_event)(TrayEvent::MenuOpened);
    }
}

impl Item {
    fn clicked(&self, x: i32, y: i32) {
        end_launch();
        (self.on_event)(click_at(x, y));
    }
}

/// The click event for an activation at `(x, y)`: the primary action, with the point as a hint.
fn click_at(x: i32, y: i32) -> TrayEvent {
    TrayEvent::Click(TrayClick {
        button: TrayButton::Left,
        anchor: None,
        point: Some((f64::from(x), f64::from(y))),
    })
}

/// Ends the launch sequence the host started for the event being handled (GNOME hands one to
/// every click and menu choice), which would show a busy cursor until it timed out.
fn end_launch() {
    if let Some(id) = ksni::current_xdg_activation_token()
        && let Err(error) = super::end_startup(&id)
    {
        log::warn!("cannot end the tray's launch sequence: {error:#}");
    }
}

/// The ksni menu for `items`; an action item reports its id through the tray's `on_event`.
fn sni_menu(items: &[TrayMenuItem]) -> Vec<ksni::MenuItem<Item>> {
    items
        .iter()
        .map(|item| match item {
            TrayMenuItem::Separator => ksni::MenuItem::Separator,
            TrayMenuItem::Action { id, title } => {
                let id = id.clone();
                ksni::menu::StandardItem {
                    label: menu_label(title),
                    activate: Box::new(move |item: &mut Item| {
                        end_launch();
                        (item.on_event)(TrayEvent::Menu(id.clone()));
                    }),
                    ..Default::default()
                }
                .into()
            }
        })
        .collect()
}

/// `title` as a DBusMenu label, where a single `_` marks the access key and `__` shows one.
fn menu_label(title: &str) -> String {
    title.replace('_', "__")
}

struct LinuxTray {
    handle: ksni::blocking::Handle<Item>,
}

impl Tray for LinuxTray {
    fn anchor(&self) -> Option<ScreenRect> {
        None
    }

    fn retitle(&self, menu: &[TrayMenuItem]) -> Result<()> {
        let applied = self.handle.update(|item| {
            if !crate::same_menu_layout(&item.menu, menu) {
                bail!("the tray menu can only get new titles, not new items");
            }
            item.menu = menu.to_vec();
            Ok(())
        });
        applied.context("the tray icon is gone")?
    }

    fn set_marks(&self, marks: &[TrayMark]) {
        // ksni sends `NewIcon` when the pixmap differs after the update.
        let mark = marks.first().copied();
        let _ = self.handle.update(|item| item.mark = mark);
    }
}

impl Drop for LinuxTray {
    fn drop(&mut self) {
        // Not waited for: the service thread removes the item from the bus on its own.
        drop(self.handle.shutdown());
    }
}

/// GNOME's AppIndicator host opens the menu on a single click; only a double or middle click
/// reaches the app.
pub(crate) fn tray_reports_clicks() -> bool {
    false
}

pub(crate) fn create_tray(
    menu: Vec<TrayMenuItem>,
    on_event: Box<dyn Fn(TrayEvent) + Send>,
) -> Result<Box<dyn Tray>> {
    let handle = Item {
        menu,
        on_event,
        mark: None,
    }
    // A watcher missing at start (a locked screen) is waited for instead of refused.
    .assume_sni_available(true)
    .spawn()
    .map_err(|error| anyhow::anyhow!("cannot show the tray icon: {error}"))?;
    Ok(Box::new(LinuxTray { handle }))
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    fn recording_item(menu: Vec<TrayMenuItem>) -> (Item, Arc<Mutex<Vec<TrayEvent>>>) {
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&events);
        let item = Item {
            menu,
            on_event: Box::new(move |event| sink.lock().unwrap().push(event)),
            mark: None,
        };
        (item, events)
    }

    #[test]
    fn the_pixmaps_carry_the_mark_and_lose_it_again() {
        let (mut item, _) = recording_item(Vec::new());
        let plain: Vec<Vec<u8>> = ksni::Tray::icon_pixmap(&item)
            .into_iter()
            .map(|icon| icon.data)
            .collect();
        assert_eq!(plain, [ICON_32.to_vec(), ICON_64.to_vec()]);
        item.mark = Some(TrayMark::Recording);
        for (icon, original) in ksni::Tray::icon_pixmap(&item).iter().zip(&plain) {
            assert_eq!(icon.data.len(), original.len(), "{} px", icon.width);
            assert_ne!(&icon.data, original, "{} px", icon.width);
        }
        item.mark = None;
        let again: Vec<Vec<u8>> = ksni::Tray::icon_pixmap(&item)
            .into_iter()
            .map(|icon| icon.data)
            .collect();
        assert_eq!(again, plain);
    }

    fn action(id: &str, title: &str) -> TrayMenuItem {
        TrayMenuItem::Action {
            id: id.into(),
            title: title.into(),
        }
    }

    #[test]
    fn each_menu_item_maps_in_order_and_reports_its_own_id() {
        let menu = vec![
            action("open", "Open Toolcrab"),
            action("settings", "Settings…"),
            TrayMenuItem::Separator,
            action("quit", "Quit Toolcrab"),
        ];
        let (mut item, events) = recording_item(menu.clone());
        let sni = sni_menu(&menu);
        assert_eq!(sni.len(), 4);
        assert!(matches!(sni[2], ksni::MenuItem::Separator));
        for (position, id) in [(3, "quit"), (0, "open"), (1, "settings")] {
            let ksni::MenuItem::Standard(standard) = &sni[position] else {
                panic!("item {position} is not an action");
            };
            (standard.activate)(&mut item);
            assert_eq!(
                events.lock().unwrap().last(),
                Some(&TrayEvent::Menu(id.into()))
            );
        }
        let labels: Vec<String> = sni
            .iter()
            .filter_map(|entry| match entry {
                ksni::MenuItem::Standard(standard) => Some(standard.label.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(labels, ["Open Toolcrab", "Settings…", "Quit Toolcrab"]);
    }

    #[test]
    fn each_menu_opening_is_reported_before_the_choice_and_leaves_the_menu_as_it_was() {
        let menu = vec![action("open", "Open Toolcrab"), action("quit", "Quit")];
        let (mut item, events) = recording_item(menu.clone());
        ksni::Tray::menu_about_to_show(&mut item);
        let sni = sni_menu(&item.menu);
        let ksni::MenuItem::Standard(open) = &sni[0] else {
            panic!("the first item is not an action");
        };
        (open.activate)(&mut item);
        ksni::Tray::menu_about_to_show(&mut item);
        ksni::Tray::menu_about_to_show(&mut item);
        assert_eq!(
            *events.lock().unwrap(),
            [
                TrayEvent::MenuOpened,
                TrayEvent::Menu("open".into()),
                TrayEvent::MenuOpened,
                TrayEvent::MenuOpened
            ]
        );
        assert_eq!(item.menu, menu);
    }

    #[test]
    fn an_empty_menu_opening_is_still_reported() {
        let (mut item, events) = recording_item(Vec::new());
        ksni::Tray::menu_about_to_show(&mut item);
        assert_eq!(*events.lock().unwrap(), [TrayEvent::MenuOpened]);
    }

    #[test]
    fn an_empty_menu_maps_to_no_items() {
        assert!(sni_menu(&[]).is_empty());
    }

    #[test]
    fn underscores_show_as_typed_and_mark_no_access_key() {
        assert_eq!(menu_label("snake_case"), "snake__case");
        assert_eq!(menu_label("_"), "__");
        assert_eq!(menu_label("a__b"), "a____b");
        assert_eq!(menu_label("no underscore"), "no underscore");
        assert_eq!(menu_label(""), "");
    }

    #[test]
    fn both_activations_are_a_left_click_at_the_reported_point_without_a_frame() {
        let (mut item, events) = recording_item(Vec::new());
        ksni::Tray::activate(&mut item, 640, 12);
        ksni::Tray::secondary_activate(&mut item, 0, 0);
        ksni::Tray::activate(&mut item, -5, i32::MAX);
        let click = |point| {
            TrayEvent::Click(TrayClick {
                button: TrayButton::Left,
                anchor: None,
                point: Some(point),
            })
        };
        assert_eq!(
            *events.lock().unwrap(),
            [
                click((640.0, 12.0)),
                click((0.0, 0.0)),
                click((-5.0, f64::from(i32::MAX)))
            ]
        );
    }

    #[test]
    fn the_tray_exists_only_with_a_watcher_on_the_bus() {
        assert_eq!(support_from(&Ok(true), false), Support::Available);
        assert_eq!(support_from(&Ok(false), false), Support::Absent);
        let failed = Err(zbus::Error::Address("no session bus".into()));
        assert_eq!(support_from(&failed, false), Support::Absent);
        assert_eq!(support_from(&failed, true), Support::Absent);
    }

    #[test]
    fn a_locked_screen_keeps_the_tray_whose_watcher_it_hides() {
        assert_eq!(support_from(&Ok(false), true), Support::Available);
        assert_eq!(support_from(&Ok(true), true), Support::Available);
    }

    #[test]
    fn a_probe_counts_only_when_it_answers_in_time() {
        assert_eq!(within(Duration::from_secs(5), || 7), Some(7));
        let started = std::time::Instant::now();
        let silent = within(Duration::from_millis(50), || {
            std::thread::sleep(Duration::from_secs(5));
        });
        assert_eq!(silent, None);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "it does not wait for the probe"
        );
    }

    #[test]
    fn a_probe_that_panics_is_no_answer() {
        assert_eq!(
            within(Duration::from_secs(5), || -> u8 { panic!("bus gone") }),
            None
        );
    }

    #[test]
    fn the_icon_pixmaps_are_square_argb_of_their_size() {
        let (item, _) = recording_item(Vec::new());
        let icons = ksni::Tray::icon_pixmap(&item);
        assert_eq!(icons.len(), 2);
        for icon in icons {
            assert_eq!(icon.width, icon.height);
            assert_eq!(icon.data.len(), (icon.width * icon.height * 4) as usize);
        }
        // The two tools cross at the centre, so a blank or misdrawn pixmap shows up here.
        let centre = (16 * 32 + 16) * 4;
        assert_eq!(ICON_32[centre], 255, "the centre is opaque");
    }
}
