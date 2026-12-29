//! Which display protocol and desktop the session runs, read from environment variables.

/// The display protocol and desktop of a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub protocol: Protocol,
    pub desktop: Desktop,
    /// A Wayland session that also has an X11 display (`DISPLAY` set), so XWayland likely runs.
    pub xwayland: bool,
}

/// The display protocol the app talks to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    Wayland,
    X11,
    Unknown,
}

/// The desktop environment or compositor family.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Desktop {
    Gnome,
    Kde,
    /// A wlroots compositor: sway, Hyprland, river, Wayfire or labwc.
    Wlroots,
    /// A desktop not listed above, as named in `XDG_CURRENT_DESKTOP`.
    Other(String),
    Unknown,
}

/// Detects the session from `env`, which returns an environment variable's value.
///
/// The protocol follows GPUI: Wayland when `WAYLAND_DISPLAY` is set, else X11 when `DISPLAY`
/// is set, else what `XDG_SESSION_TYPE` says. Blank values count as unset. The desktop is the
/// first known entry of the colon-separated `XDG_CURRENT_DESKTOP` (any case), else its first
/// entry as [`Desktop::Other`].
pub fn detect(env: impl Fn(&str) -> Option<String>) -> Session {
    let set = |name: &str| env(name).filter(|value| !value.trim().is_empty());
    let protocol = if set("WAYLAND_DISPLAY").is_some() {
        Protocol::Wayland
    } else if set("DISPLAY").is_some() {
        Protocol::X11
    } else {
        match set("XDG_SESSION_TYPE")
            .map(|kind| kind.trim().to_ascii_lowercase())
            .as_deref()
        {
            Some("wayland") => Protocol::Wayland,
            Some("x11") => Protocol::X11,
            _ => Protocol::Unknown,
        }
    };
    Session {
        protocol,
        desktop: desktop(set("XDG_CURRENT_DESKTOP").as_deref().unwrap_or("")),
        xwayland: protocol == Protocol::Wayland && set("DISPLAY").is_some(),
    }
}

/// The protocol the app's windows should use in `session`: X11 through XWayland on GNOME, whose
/// Wayland compositor lets no client place its windows or keep them on top; elsewhere the
/// session's own protocol.
///
/// Decision record: `docs/adr/0114-known-limit-no-native-wayland-backend.md`.
pub fn backend(session: &Session) -> Protocol {
    if session.protocol == Protocol::Wayland
        && session.desktop == Desktop::Gnome
        && session.xwayland
    {
        Protocol::X11
    } else {
        session.protocol
    }
}

/// This process's session on Linux, read from its environment; `None` on any other OS.
pub fn current() -> Option<Session> {
    cfg!(target_os = "linux").then(|| detect(|name| std::env::var(name).ok()))
}

fn desktop(list: &str) -> Desktop {
    let entries: Vec<&str> = list
        .split(':')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .collect();
    let known = entries
        .iter()
        .find_map(|entry| match entry.to_ascii_lowercase().as_str() {
            "gnome" => Some(Desktop::Gnome),
            "kde" => Some(Desktop::Kde),
            "sway" | "hyprland" | "river" | "wayfire" | "labwc" => Some(Desktop::Wlroots),
            _ => None,
        });
    match (known, entries.first()) {
        (Some(desktop), _) => desktop,
        (None, Some(first)) => Desktop::Other((*first).to_string()),
        (None, None) => Desktop::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn detect_with(vars: &[(&str, &str)]) -> Session {
        detect(|name| {
            vars.iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.to_string())
        })
    }

    fn protocol(vars: &[(&str, &str)]) -> Protocol {
        detect_with(vars).protocol
    }

    fn desktop_of(list: &str) -> Desktop {
        detect_with(&[("XDG_CURRENT_DESKTOP", list)]).desktop
    }

    #[test]
    fn nothing_set_is_unknown() {
        assert_eq!(
            detect_with(&[]),
            Session {
                protocol: Protocol::Unknown,
                desktop: Desktop::Unknown,
                xwayland: false,
            }
        );
    }

    #[test]
    fn wayland_display_wins_over_display_and_session_type() {
        assert_eq!(
            protocol(&[("WAYLAND_DISPLAY", "wayland-0")]),
            Protocol::Wayland
        );
        assert_eq!(
            protocol(&[
                ("WAYLAND_DISPLAY", "wayland-0"),
                ("DISPLAY", ":0"),
                ("XDG_SESSION_TYPE", "x11"),
            ]),
            Protocol::Wayland,
            "XWayland session: both displays set"
        );
    }

    #[test]
    fn xwayland_is_likely_only_in_wayland_with_an_x11_display() {
        let xwayland = |vars: &[(&str, &str)]| detect_with(vars).xwayland;
        assert!(xwayland(&[
            ("WAYLAND_DISPLAY", "wayland-0"),
            ("DISPLAY", ":0")
        ]));
        assert!(
            !xwayland(&[("XDG_SESSION_TYPE", "wayland"), ("DISPLAY", ":0")]),
            "the app talks X11 here"
        );
        assert!(
            !xwayland(&[("WAYLAND_DISPLAY", "wayland-0")]),
            "no X11 display"
        );
        assert!(
            !xwayland(&[("WAYLAND_DISPLAY", "wayland-0"), ("DISPLAY", " ")]),
            "blank"
        );
        assert!(!xwayland(&[("DISPLAY", ":0")]), "plain X11");
        assert!(!xwayland(&[]));
    }

    fn backend_of(vars: &[(&str, &str)]) -> Protocol {
        backend(&detect_with(vars))
    }

    #[test]
    fn gnome_wayland_with_xwayland_uses_x11() {
        assert_eq!(
            backend_of(&[
                ("WAYLAND_DISPLAY", "wayland-0"),
                ("DISPLAY", ":0"),
                ("XDG_CURRENT_DESKTOP", "ubuntu:GNOME"),
            ]),
            Protocol::X11
        );
        assert_eq!(
            backend_of(&[
                ("WAYLAND_DISPLAY", "wayland-0"),
                ("DISPLAY", ":1"),
                ("XDG_CURRENT_DESKTOP", "GNOME"),
            ]),
            Protocol::X11
        );
    }

    #[test]
    fn gnome_wayland_without_xwayland_stays_on_wayland() {
        assert_eq!(
            backend_of(&[
                ("WAYLAND_DISPLAY", "wayland-0"),
                ("XDG_CURRENT_DESKTOP", "GNOME"),
            ]),
            Protocol::Wayland
        );
        assert_eq!(
            backend_of(&[
                ("WAYLAND_DISPLAY", "wayland-0"),
                ("DISPLAY", " "),
                ("XDG_CURRENT_DESKTOP", "GNOME"),
            ]),
            Protocol::Wayland,
            "blank DISPLAY"
        );
    }

    #[test]
    fn other_wayland_desktops_keep_wayland() {
        for desktop in ["KDE", "sway", "Hyprland", "XFCE", "GNOME-Classic", ""] {
            assert_eq!(
                backend_of(&[
                    ("WAYLAND_DISPLAY", "wayland-0"),
                    ("DISPLAY", ":0"),
                    ("XDG_CURRENT_DESKTOP", desktop),
                ]),
                Protocol::Wayland,
                "{desktop:?}"
            );
        }
    }

    #[test]
    fn x11_and_unknown_sessions_keep_their_protocol() {
        assert_eq!(
            backend_of(&[("DISPLAY", ":0"), ("XDG_CURRENT_DESKTOP", "GNOME")]),
            Protocol::X11,
            "GNOME on Xorg"
        );
        assert_eq!(backend_of(&[("DISPLAY", ":0")]), Protocol::X11);
        assert_eq!(
            backend_of(&[("XDG_CURRENT_DESKTOP", "GNOME")]),
            Protocol::Unknown
        );
        assert_eq!(
            backend_of(&[
                ("XDG_SESSION_TYPE", "wayland"),
                ("XDG_CURRENT_DESKTOP", "GNOME")
            ]),
            Protocol::Wayland,
            "no display variables: nothing to switch to"
        );
        assert_eq!(backend_of(&[]), Protocol::Unknown);
    }

    #[test]
    fn the_current_session_exists_only_on_linux() {
        assert_eq!(current().is_some(), cfg!(target_os = "linux"));
    }

    #[test]
    fn display_alone_is_x11_even_in_a_wayland_session() {
        assert_eq!(protocol(&[("DISPLAY", ":0")]), Protocol::X11);
        assert_eq!(
            protocol(&[("DISPLAY", ":1"), ("XDG_SESSION_TYPE", "wayland")]),
            Protocol::X11
        );
    }

    #[test]
    fn empty_and_blank_displays_count_as_unset() {
        assert_eq!(
            protocol(&[("WAYLAND_DISPLAY", ""), ("DISPLAY", ":0")]),
            Protocol::X11
        );
        assert_eq!(
            protocol(&[("WAYLAND_DISPLAY", " "), ("DISPLAY", "")]),
            Protocol::Unknown
        );
        assert_eq!(
            protocol(&[
                ("WAYLAND_DISPLAY", ""),
                ("DISPLAY", ""),
                ("XDG_SESSION_TYPE", "wayland")
            ]),
            Protocol::Wayland
        );
    }

    #[test]
    fn session_type_is_the_fallback_in_any_case() {
        assert_eq!(protocol(&[("XDG_SESSION_TYPE", "x11")]), Protocol::X11);
        assert_eq!(protocol(&[("XDG_SESSION_TYPE", "X11")]), Protocol::X11);
        assert_eq!(
            protocol(&[("XDG_SESSION_TYPE", "Wayland")]),
            Protocol::Wayland
        );
        assert_eq!(protocol(&[("XDG_SESSION_TYPE", "tty")]), Protocol::Unknown);
        assert_eq!(protocol(&[("XDG_SESSION_TYPE", "")]), Protocol::Unknown);
        assert_eq!(
            protocol(&[("XDG_SESSION_TYPE", "x11-ish")]),
            Protocol::Unknown
        );
    }

    #[test]
    fn gnome_on_xorg() {
        assert_eq!(
            detect_with(&[
                ("DISPLAY", ":0"),
                ("XDG_SESSION_TYPE", "x11"),
                ("XDG_CURRENT_DESKTOP", "ubuntu:GNOME"),
            ]),
            Session {
                protocol: Protocol::X11,
                desktop: Desktop::Gnome,
                xwayland: false,
            }
        );
    }

    #[test]
    fn known_desktops_in_any_case() {
        assert_eq!(desktop_of("GNOME"), Desktop::Gnome);
        assert_eq!(desktop_of("gnome"), Desktop::Gnome);
        assert_eq!(desktop_of("KDE"), Desktop::Kde);
        assert_eq!(desktop_of("kde"), Desktop::Kde);
        for name in ["sway", "Hyprland", "river", "Wayfire", "labwc", "SWAY"] {
            assert_eq!(desktop_of(name), Desktop::Wlroots, "{name}");
        }
    }

    #[test]
    fn first_known_entry_of_a_list_wins() {
        assert_eq!(desktop_of("ubuntu:GNOME"), Desktop::Gnome);
        assert_eq!(desktop_of("pop:GNOME"), Desktop::Gnome);
        assert_eq!(desktop_of("GNOME-Classic:GNOME"), Desktop::Gnome);
        assert_eq!(desktop_of("KDE:GNOME"), Desktop::Kde);
        assert_eq!(desktop_of("Unity:sway"), Desktop::Wlroots);
    }

    #[test]
    fn unknown_desktop_keeps_its_first_name() {
        assert_eq!(desktop_of("XFCE"), Desktop::Other("XFCE".into()));
        assert_eq!(
            desktop_of("X-Cinnamon:Cinnamon"),
            Desktop::Other("X-Cinnamon".into())
        );
        assert_eq!(desktop_of(":Budgie:"), Desktop::Other("Budgie".into()));
    }

    #[test]
    fn near_misses_are_not_known_desktops() {
        assert_eq!(
            desktop_of("GNOME-Classic"),
            Desktop::Other("GNOME-Classic".into())
        );
        assert_eq!(desktop_of("swayfx"), Desktop::Other("swayfx".into()));
    }

    #[test]
    fn empty_desktop_lists_are_unknown() {
        assert_eq!(desktop_of(""), Desktop::Unknown);
        assert_eq!(desktop_of("  "), Desktop::Unknown);
        assert_eq!(desktop_of(":"), Desktop::Unknown);
        assert_eq!(desktop_of(" : : "), Desktop::Unknown);
    }

    #[test]
    fn entries_are_trimmed() {
        assert_eq!(desktop_of(" GNOME "), Desktop::Gnome);
        assert_eq!(desktop_of("ubuntu: GNOME"), Desktop::Gnome);
    }
}
