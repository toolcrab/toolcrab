//! Which app made the copy that owns the X11 CLIPBOARD (or the selection that owns PRIMARY), and
//! how far this session can tell. The
//! owner window names its process (`_NET_WM_PID` up to its top-level, else the X-Resource
//! client pid); where the compositor's bridge owns it (a Wayland app's copy under XWayland),
//! only an active X window with a pid of its own names one. Plain Rust, so it builds and is
//! tested on every OS; `clipboard.rs` does the X11 calls. An app it cannot name is `None`.

use super::selection::is_own_owner;
use super::session::{Protocol, Session};
use crate::{AppId, Pid, Support};

/// The text key of the limit under XWayland: only X11 apps are recognised.
pub const XWAYLAND_LIMIT: &str = "platform.limited.xwayland";
/// How many windows are asked for `_NET_WM_PID`: the owner and its parents.
pub const MAX_WINDOW_DEPTH: usize = 8;

/// What [`source_app`] asks the X server and the system. Windows are X ids, never 0.
pub trait SourceLookups {
    /// The selection's owner window now; `None` while no one owns it or the ask failed.
    fn owner(&self) -> Option<u32>;
    /// The `_NET_WM_PID` set on `window` itself.
    fn wm_pid(&self, window: u32) -> Option<Pid>;
    /// The parent of `window`; `None` at the root or once it is gone.
    fn parent(&self, window: u32) -> Option<u32>;
    /// The process of the X client that made `window` (X-Resource `LOCAL_CLIENT_PID`).
    fn client_pid(&self, window: u32) -> Option<Pid>;
    /// The window manager's process: under XWayland, the compositor whose bridge window owns
    /// what a Wayland app copied.
    fn compositor_pid(&self) -> Option<Pid>;
    /// The window the root's `_NET_ACTIVE_WINDOW` names.
    fn active_window(&self) -> Option<u32>;
    /// The app `pid` belongs to, its parents asked too (`owning_app`).
    fn app(&self, pid: Pid) -> Option<AppId>;
}

/// Toolcrab itself.
#[derive(Debug, Clone, Copy)]
pub struct Own<'a> {
    /// The clipboard owner thread's window, 0 while there is none.
    pub window: u32,
    pub pid: Pid,
    /// The app Toolcrab's own copies are named; `None` names no source (its clipboard copies).
    pub named: Option<&'a AppId>,
}

/// The app that made the copy `owner` (the owner when the read began) holds. `own.named` when
/// the owner is Toolcrab; `None` when it names no app or changed before the answer was found.
/// `resource_mask` is the setup's `resource_id_mask`: ids outside it name the X client.
pub fn source_app(
    x: &impl SourceLookups,
    owner: u32,
    own: Own,
    resource_mask: u32,
) -> Option<AppId> {
    if owner == 0 {
        return None;
    }
    if is_own_owner(owner, own.window) {
        return own.named.cloned();
    }
    let compositor = x.compositor_pid();
    let pid = window_pid(x, owner, resource_mask).or_else(|| x.client_pid(owner));
    let bridged = pid.is_none() || (compositor.is_some() && pid == compositor);
    let pid = if bridged {
        // The bridge holds a Wayland app's copy: only a real X client in front can be named.
        x.active_window()
            .and_then(|active| x.wm_pid(active))
            .filter(|active| Some(*active) != compositor)?
    } else {
        pid?
    };
    if pid == own.pid {
        return own.named.cloned();
    }
    let app = x.app(pid)?;
    (x.owner() == Some(owner)).then_some(app)
}

/// `_NET_WM_PID` of `window` or of its nearest parent made by the same X client (a toolkit's
/// child window); the window manager's frame around it is another client's.
fn window_pid(x: &impl SourceLookups, window: u32, resource_mask: u32) -> Option<Pid> {
    let client = |id: u32| id & !resource_mask;
    let mut at = window;
    for _ in 0..MAX_WINDOW_DEPTH {
        if let Some(pid) = x.wm_pid(at) {
            return Some(pid);
        }
        at = x
            .parent(at)
            .filter(|parent| client(*parent) == client(window))?;
    }
    None
}

/// How far `session` tells a copy's app, where the clipboard watch has `pasteboard`: fully on
/// X11, only for X11 apps under XWayland, not at all without an X server.
pub fn support(session: &Session, pasteboard: Support) -> Support {
    if !pasteboard.usable() {
        return Support::Absent;
    }
    match session.protocol {
        Protocol::X11 => Support::Available,
        Protocol::Wayland if session.xwayland => Support::Limited(XWAYLAND_LIMIT),
        Protocol::Wayland | Protocol::Unknown => Support::Absent,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linux::session::detect;
    use std::cell::Cell;
    use std::collections::HashMap;

    const MASK: u32 = 0x001f_ffff;
    const OWN: Own = Own {
        window: 0x0260_0001,
        pid: Pid(500),
        named: None,
    };
    const SHELL: Pid = Pid(900);
    const EDITOR: Pid = Pid(1200);

    #[derive(Default)]
    struct Fake {
        owners: Vec<u32>,
        asked: Cell<usize>,
        wm_pids: HashMap<u32, Pid>,
        parents: HashMap<u32, u32>,
        clients: HashMap<u32, Pid>,
        compositor: Option<Pid>,
        active: Option<u32>,
        apps: HashMap<Pid, &'static str>,
    }

    impl Fake {
        /// An X11 session where `owner` still owns the CLIPBOARD after the lookup.
        fn owned_by(owner: u32) -> Self {
            Self {
                owners: vec![owner],
                compositor: Some(SHELL),
                apps: HashMap::from([(EDITOR, "org.gnome.TextEditor"), (Pid(1300), "firefox")]),
                ..Self::default()
            }
        }
    }

    impl SourceLookups for Fake {
        fn owner(&self) -> Option<u32> {
            let at = self.asked.replace(self.asked.get() + 1);
            self.owners
                .get(at.min(self.owners.len().saturating_sub(1)))
                .copied()
        }
        fn wm_pid(&self, window: u32) -> Option<Pid> {
            self.wm_pids.get(&window).copied()
        }
        fn parent(&self, window: u32) -> Option<u32> {
            self.parents.get(&window).copied()
        }
        fn client_pid(&self, window: u32) -> Option<Pid> {
            self.clients.get(&window).copied()
        }
        fn compositor_pid(&self) -> Option<Pid> {
            self.compositor
        }
        fn active_window(&self) -> Option<u32> {
            self.active
        }
        fn app(&self, pid: Pid) -> Option<AppId> {
            self.apps.get(&pid).map(|id| AppId::parse(id))
        }
    }

    fn app(id: &str) -> Option<AppId> {
        Some(AppId::parse(id))
    }

    fn source(fake: &Fake, owner: u32) -> Option<AppId> {
        source_app(fake, owner, OWN, MASK)
    }

    #[test]
    fn the_owner_window_names_its_app() {
        let mut fake = Fake::owned_by(0x0340_0007);
        fake.wm_pids.insert(0x0340_0007, EDITOR);
        assert_eq!(source(&fake, 0x0340_0007), app("org.gnome.TextEditor"));
    }

    #[test]
    fn a_child_window_names_the_app_of_its_top_level() {
        let mut fake = Fake::owned_by(0x0340_0009);
        fake.parents.insert(0x0340_0009, 0x0340_0008);
        fake.parents.insert(0x0340_0008, 0x0340_0007);
        fake.wm_pids.insert(0x0340_0007, EDITOR);
        assert_eq!(source(&fake, 0x0340_0009), app("org.gnome.TextEditor"));
    }

    #[test]
    fn the_walk_stops_at_another_clients_window_and_asks_the_owners_client() {
        let mut fake = Fake::owned_by(0x0340_0009);
        fake.parents.insert(0x0340_0009, 0x0120_0004);
        fake.wm_pids.insert(0x0120_0004, Pid(1300));
        fake.clients.insert(0x0340_0009, EDITOR);
        assert_eq!(
            source(&fake, 0x0340_0009),
            app("org.gnome.TextEditor"),
            "the window manager's frame is not the copier"
        );
    }

    #[test]
    fn the_walk_is_bounded() {
        let mut fake = Fake::owned_by(0x0340_0001);
        for window in 0x0340_0001..0x0340_0001 + MAX_WINDOW_DEPTH as u32 + 1 {
            fake.parents.insert(window, window + 1);
        }
        fake.wm_pids
            .insert(0x0340_0001 + MAX_WINDOW_DEPTH as u32, EDITOR);
        assert_eq!(source(&fake, 0x0340_0001), None, "too deep, no X-Resource");
        fake.wm_pids
            .insert(0x0340_0000 + MAX_WINDOW_DEPTH as u32, EDITOR);
        assert_eq!(source(&fake, 0x0340_0001), app("org.gnome.TextEditor"));
    }

    #[test]
    fn an_owner_without_a_pid_is_named_by_its_x_client() {
        let mut fake = Fake::owned_by(0x0340_0007);
        fake.clients.insert(0x0340_0007, EDITOR);
        assert_eq!(source(&fake, 0x0340_0007), app("org.gnome.TextEditor"));
    }

    #[test]
    fn toolcrabs_own_copy_names_no_app() {
        let mut fake = Fake::owned_by(OWN.window);
        fake.clients.insert(OWN.window, OWN.pid);
        fake.apps.insert(OWN.pid, "toolcrab");
        assert_eq!(source(&fake, OWN.window), None);
        let gpui = 0x0280_0003;
        let mut fake = Fake::owned_by(gpui);
        fake.wm_pids.insert(gpui, OWN.pid);
        fake.apps.insert(OWN.pid, "toolcrab");
        assert_eq!(
            source(&fake, gpui),
            None,
            "a copy from Toolcrab's own window"
        );
    }

    #[test]
    fn toolcrabs_own_selection_is_named_as_asked() {
        let toolcrab = AppId::parse("desktop:org.toolcrab.Toolcrab");
        let own = Own {
            named: Some(&toolcrab),
            ..OWN
        };
        let gpui = 0x0280_0003;
        let mut fake = Fake::owned_by(gpui);
        fake.wm_pids.insert(gpui, OWN.pid);
        assert_eq!(source_app(&fake, gpui, own, MASK), Some(toolcrab.clone()));
        let mut fake = Fake::owned_by(gpui);
        fake.clients.insert(gpui, OWN.pid);
        assert_eq!(
            source_app(&fake, gpui, own, MASK),
            Some(toolcrab.clone()),
            "by its X client"
        );
        let fake = Fake::owned_by(OWN.window);
        assert_eq!(
            source_app(&fake, OWN.window, own, MASK),
            Some(toolcrab.clone())
        );
        let mut fake = Fake::owned_by(0x0340_0007);
        fake.wm_pids.insert(0x0340_0007, EDITOR);
        assert_eq!(
            source_app(&fake, 0x0340_0007, own, MASK),
            app("org.gnome.TextEditor"),
            "another app's selection"
        );
        assert_eq!(source_app(&fake, 0, own, MASK), None, "no owner");
    }

    #[test]
    fn the_bridge_owner_names_the_active_x_app() {
        let bridge = 0x0040_0010;
        let mut fake = Fake::owned_by(bridge);
        fake.clients.insert(bridge, SHELL);
        fake.active = Some(0x0340_0007);
        fake.wm_pids.insert(0x0340_0007, Pid(1300));
        assert_eq!(source(&fake, bridge), app("firefox"));
    }

    #[test]
    fn the_bridge_owner_with_the_dummy_active_window_names_none() {
        let bridge = 0x0040_0010;
        let mut fake = Fake::owned_by(bridge);
        fake.clients.insert(bridge, SHELL);
        fake.active = Some(0x0040_0003);
        fake.clients.insert(0x0040_0003, SHELL);
        assert_eq!(source(&fake, bridge), None, "a Wayland app is in front");
        fake.wm_pids.insert(0x0040_0003, SHELL);
        fake.apps.insert(SHELL, "org.gnome.Shell");
        assert_eq!(source(&fake, bridge), None, "the compositor is no source");
        fake.active = None;
        assert_eq!(source(&fake, bridge), None, "no window active");
    }

    #[test]
    fn an_owner_with_no_pid_at_all_counts_as_the_bridge() {
        let mut fake = Fake::owned_by(0x0040_0010);
        assert_eq!(source(&fake, 0x0040_0010), None);
        fake.active = Some(0x0340_0007);
        fake.wm_pids.insert(0x0340_0007, EDITOR);
        assert_eq!(source(&fake, 0x0040_0010), app("org.gnome.TextEditor"));
        fake.wm_pids.insert(0x0340_0007, OWN.pid);
        fake.apps.insert(OWN.pid, "toolcrab");
        assert_eq!(source(&fake, 0x0040_0010), None, "Toolcrab in front");
    }

    #[test]
    fn a_pid_of_no_app_names_none_and_never_the_active_window() {
        let mut fake = Fake::owned_by(0x0340_0007);
        fake.wm_pids.insert(0x0340_0007, Pid(4242));
        fake.active = Some(0x0360_0001);
        fake.wm_pids.insert(0x0360_0001, EDITOR);
        assert_eq!(source(&fake, 0x0340_0007), None);
    }

    #[test]
    fn a_wrapper_process_names_the_app_owning_app_finds() {
        let mut fake = Fake::owned_by(0x0340_0007);
        let wrapper = Pid(1201);
        fake.wm_pids.insert(0x0340_0007, wrapper);
        fake.apps.insert(wrapper, "org.gnome.TextEditor");
        assert_eq!(source(&fake, 0x0340_0007), app("org.gnome.TextEditor"));
    }

    #[test]
    fn an_owner_change_during_the_lookup_names_none() {
        let mut fake = Fake::owned_by(0x0340_0007);
        fake.owners = vec![0x0360_0001];
        fake.wm_pids.insert(0x0340_0007, EDITOR);
        assert_eq!(source(&fake, 0x0340_0007), None, "another app copied");
        fake.owners = vec![];
        assert_eq!(source(&fake, 0x0340_0007), None, "the owner went away");
    }

    #[test]
    fn no_owner_names_none() {
        let fake = Fake::owned_by(0);
        assert_eq!(source(&fake, 0), None);
    }

    #[test]
    fn x11_tells_every_app_xwayland_only_x11_apps_and_wayland_alone_none() {
        let session = |vars: &[(&str, &str)]| {
            detect(|name| {
                vars.iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| value.to_string())
            })
        };
        let x11 = session(&[("DISPLAY", ":0")]);
        let xwayland = session(&[("WAYLAND_DISPLAY", "wayland-0"), ("DISPLAY", ":0")]);
        let wayland = session(&[("WAYLAND_DISPLAY", "wayland-0")]);
        assert_eq!(support(&x11, Support::Available), Support::Available);
        assert_eq!(
            support(&xwayland, Support::Available),
            Support::Limited(XWAYLAND_LIMIT)
        );
        assert_eq!(support(&wayland, Support::Available), Support::Absent);
        assert_eq!(support(&session(&[]), Support::Available), Support::Absent);
        for session in [x11, xwayland] {
            assert_eq!(
                support(&session, Support::Absent),
                Support::Absent,
                "no clipboard watch, no source"
            );
        }
    }
}
