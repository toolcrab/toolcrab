//! `toolcrab doctor`: what this system can and cannot do, as text or JSON for a bug report. It
//! runs in the CLI process, without the app, and prints no personal data: no user, host,
//! clipboard, app or process names, and no path but the log file's, home folder as `~`.

use std::path::Path;

use crate::permissions::Need;
use serde_json::{Map, Value, json};
use toolcrab_core::COMMANDS_COMMAND;
use toolcrab_ipc::{NotRunning, Request};
use toolcrab_platform::linux::session::{self, Desktop, Protocol, Session};
use toolcrab_platform::{AppDirs, Capabilities, LoginCommand, LoginItem, Permission, Support};

/// Everything the report says, read once from this machine.
#[derive(Debug, Clone, PartialEq)]
pub struct Facts {
    pub version: &'static str,
    pub debug: bool,
    pub os: &'static str,
    pub os_version: Option<String>,
    pub arch: &'static str,
    /// Only on Linux.
    pub session: Option<Session>,
    pub app: AppState,
    /// The entry that starts the app at login; `None` where it cannot be read.
    pub login_item: Option<LoginItem>,
    pub capabilities: Capabilities,
    /// The checks of the undocumented sound interfaces, by name (Windows only,
    /// [`toolcrab_platform::interface_checks`]).
    pub interfaces: Vec<(&'static str, &'static str)>,
    /// The permissions this OS asks for ([`permission_states`]), in [`Need::ALL`] order.
    pub permissions: Vec<(Need, Permission)>,
    pub dirs: [(&'static str, DirState); 5],
}

/// Whether the app answers on its IPC endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppState {
    Running,
    NotRunning,
    /// Something listens but gave no valid answer.
    NoAnswer,
}

/// One of the app's folders.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirState {
    Ok,
    Missing,
    /// This OS has no such folder.
    None,
    /// The folders could not be worked out (no home folder).
    Unknown,
}

/// Prints the report and the log file's path (home folder as `~`, "unknown" without one) and
/// returns the exit code.
pub fn run(as_json: bool) -> i32 {
    let facts = facts(app_state());
    let home = std::env::home_dir().unwrap_or_default();
    let log = crate::app_log::path().map_or_else(
        || "unknown".to_string(),
        |path| crate::crash::scrub(&path.to_string_lossy(), &home.to_string_lossy()),
    );
    let output = if as_json {
        let mut report = json(&facts);
        report["log"] = Value::String(log);
        format!(
            "{}\n",
            serde_json::to_string_pretty(&report).expect("plain JSON")
        )
    } else {
        format!("{}\nLog file: {log}\n", text(&facts))
    };
    crate::cli::print_text(&output)
        .err()
        .unwrap_or(crate::cli::EXIT_OK)
}

/// Asks the app for its command list, which changes nothing in it.
pub(crate) fn app_state() -> AppState {
    let Ok(endpoint) = crate::ipc::endpoint() else {
        return AppState::NotRunning;
    };
    match toolcrab_ipc::send(&endpoint, &Request::new(COMMANDS_COMMAND, json!({}))) {
        Ok(response) if response.ok => AppState::Running,
        Err(error) if error.is::<NotRunning>() => AppState::NotRunning,
        _ => AppState::NoAnswer,
    }
}

/// The permissions of the shared list ([`Need`]) that the OS `os` asks for, each as
/// `read` says.
pub fn permission_states(os: &str, read: impl Fn(Need) -> Permission) -> Vec<(Need, Permission)> {
    Need::ALL
        .into_iter()
        .filter(|need| need.asked_on(os))
        .map(|need| (need, read(need)))
        .collect()
}

/// This machine's facts, with `app` as given.
pub fn facts(app: AppState) -> Facts {
    let dirs = match toolcrab_platform::app_dirs() {
        Ok(dirs) => dir_states(&dirs, Path::is_dir),
        Err(_) => DIR_NAMES.map(|name| (name, DirState::Unknown)),
    };
    let login_item = LoginCommand::this_program(&[crate::cli::BACKGROUND])
        .and_then(|command| toolcrab_platform::launch_at_login(&command))
        .ok();
    Facts {
        version: env!("CARGO_PKG_VERSION"),
        debug: cfg!(debug_assertions),
        os: toolcrab_platform::os_words().name,
        os_version: toolcrab_platform::os_version(),
        arch: std::env::consts::ARCH,
        session: session::current(),
        app,
        login_item,
        capabilities: toolcrab_platform::capabilities(),
        interfaces: toolcrab_platform::interface_checks(),
        permissions: permission_states(std::env::consts::OS, |need| match need {
            Need::Accessibility => toolcrab_platform::accessibility(),
            Need::Microphone => Need::Microphone.state(),
            Need::LaunchAtLogin => crate::login_item::item_permission(login_item),
            Need::Notifications => {
                toolcrab_platform::notifications_within(std::time::Duration::from_secs(2))
            }
        }),
        dirs,
    }
}

const DIR_NAMES: [&str; 5] = ["config", "data", "state", "cache", "runtime"];

/// Each folder's state, `exists` telling whether a path is a folder.
pub fn dir_states(dirs: &AppDirs, exists: impl Fn(&Path) -> bool) -> [(&'static str, DirState); 5] {
    let state = |dir: Option<&Path>| match dir {
        Some(dir) if exists(dir) => DirState::Ok,
        Some(_) => DirState::Missing,
        None => DirState::None,
    };
    let paths = [
        Some(dirs.config.as_path()),
        Some(dirs.data.as_path()),
        Some(dirs.state.as_path()),
        Some(dirs.cache.as_path()),
        dirs.runtime.as_deref(),
    ];
    std::array::from_fn(|index| (DIR_NAMES[index], state(paths[index])))
}

/// `macOS 15.1 (aarch64)`: the OS line of this report and of an error report.
pub fn os_text(os: &str, os_version: Option<&str>, arch: &str) -> String {
    format!("{os} {} ({arch})", os_version.unwrap_or("unknown"))
}

/// [`os_text`] of this machine.
pub fn this_os_text() -> String {
    os_text(
        toolcrab_platform::os_words().name,
        toolcrab_platform::os_version().as_deref(),
        std::env::consts::ARCH,
    )
}

/// The head of [`text`]: version, OS, session, app and login entry, for an issue report.
pub fn summary(facts: &Facts) -> String {
    let mut text = format!(
        "Toolcrab {} ({})\nOS: {}\n",
        facts.version,
        profile(facts),
        os_text(facts.os, facts.os_version.as_deref(), facts.arch)
    );
    if let Some(session) = &facts.session {
        text += &format!(
            "Session: {}\nDesktop: {}\nXWayland: {}\n",
            protocol_word(session.protocol),
            desktop_word(&session.desktop),
            xwayland_word(session.xwayland)
        );
    }
    text += &format!(
        "App: {}\nLaunch at login: {}\n",
        app_word(facts.app),
        login_word(facts.login_item)
    );
    text
}

/// The report as text, one `name  value` line per fact.
pub fn text(facts: &Facts) -> String {
    let mut text = summary(facts);
    let mut section = |title: &str, rows: Vec<(&str, String)>| {
        text += &format!("\n{title}:\n");
        for (name, value) in rows {
            text += &format!("  {name:<17} {value}\n");
        }
    };
    section("Capabilities", capability_rows(facts));
    section("Permissions (of this process)", permission_rows(facts));
    section("Directories", dir_rows(facts));
    text
}

/// The report as one JSON object, with the same words as [`text`].
pub fn json(facts: &Facts) -> Value {
    let object = |rows: Vec<(&str, String)>| {
        Value::Object(
            rows.into_iter()
                .map(|(name, value)| (name.to_string(), Value::String(value)))
                .collect::<Map<_, _>>(),
        )
    };
    let mut report = json!({
        "version": facts.version,
        "profile": profile(facts),
        "os": facts.os,
        "os_version": os_version(facts),
        "arch": facts.arch,
        "app": app_word(facts.app),
        "launch_at_login": login_word(facts.login_item),
        "capabilities": object(capability_rows(facts)),
        "permissions": object(permission_rows(facts)),
        "directories": object(dir_rows(facts)),
    });
    if let Some(session) = &facts.session {
        report["session"] = json!({
            "type": protocol_word(session.protocol),
            "desktop": desktop_word(&session.desktop),
            "xwayland": xwayland_word(session.xwayland),
        });
    }
    report
}

fn profile(facts: &Facts) -> &'static str {
    if facts.debug { "debug" } else { "release" }
}

fn os_version(facts: &Facts) -> &str {
    facts.os_version.as_deref().unwrap_or("unknown")
}

fn capability_rows(facts: &Facts) -> Vec<(&'static str, String)> {
    let mut rows: Vec<_> = facts
        .capabilities
        .entries()
        .into_iter()
        .map(|(name, support)| (name, support_word(support)))
        .collect();
    rows.extend(
        facts
            .interfaces
            .iter()
            .map(|(name, check)| (*name, check.to_string())),
    );
    rows
}

fn permission_rows(facts: &Facts) -> Vec<(&'static str, String)> {
    facts
        .permissions
        .iter()
        .map(|(need, state)| (need.id(), permission_word(*state).to_string()))
        .collect()
}

fn dir_rows(facts: &Facts) -> Vec<(&'static str, String)> {
    facts
        .dirs
        .iter()
        .map(|(name, state)| (*name, dir_word(*state).to_string()))
        .collect()
}

fn support_word(support: Support) -> String {
    match support {
        Support::Available => "available".into(),
        Support::Limited(key) => format!("limited ({key})"),
        Support::Absent => "absent".into(),
    }
}

fn permission_word(permission: Permission) -> &'static str {
    match permission {
        Permission::Granted => "granted",
        Permission::Missing { .. } => "missing",
        Permission::NotNeeded => "not applicable",
    }
}

fn dir_word(state: DirState) -> &'static str {
    match state {
        DirState::Ok => "ok",
        DirState::Missing => "missing",
        DirState::None => "none",
        DirState::Unknown => "unknown",
    }
}

fn app_word(app: AppState) -> &'static str {
    match app {
        AppState::Running => "running",
        AppState::NotRunning => "not running",
        AppState::NoAnswer => "not answering",
    }
}

fn login_word(item: Option<LoginItem>) -> &'static str {
    match item {
        Some(LoginItem::On { stale: false }) => "on",
        Some(LoginItem::On { stale: true }) => "on, for another path",
        Some(LoginItem::Off) => "off",
        Some(LoginItem::OffBySystem) => "off in the system's settings",
        None => "unknown",
    }
}

fn protocol_word(protocol: Protocol) -> &'static str {
    match protocol {
        Protocol::Wayland => "Wayland",
        Protocol::X11 => "X11",
        Protocol::Unknown => "unknown",
    }
}

fn desktop_word(desktop: &Desktop) -> &str {
    match desktop {
        Desktop::Gnome => "GNOME",
        Desktop::Kde => "KDE",
        Desktop::Wlroots => "wlroots",
        Desktop::Other(name) => name,
        Desktop::Unknown => "unknown",
    }
}

fn xwayland_word(likely: bool) -> &'static str {
    if likely { "likely" } else { "unlikely" }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn fixed() -> Facts {
        let mut capabilities = Capabilities::ALL;
        capabilities.source_app = Support::Limited("platform.limited.xwayland");
        capabilities.media_keys = Support::Absent;
        Facts {
            version: "1.2.3",
            debug: false,
            os: "macOS",
            os_version: Some("15.1".into()),
            arch: "aarch64",
            session: None,
            app: AppState::NotRunning,
            login_item: Some(LoginItem::On { stale: false }),
            capabilities,
            interfaces: Vec::new(),
            permissions: vec![
                (
                    Need::Accessibility,
                    Permission::Missing { can_request: true },
                ),
                (Need::Microphone, Permission::Granted),
                (
                    Need::LaunchAtLogin,
                    Permission::Missing { can_request: false },
                ),
            ],
            dirs: [
                ("config", DirState::Ok),
                ("data", DirState::Ok),
                ("state", DirState::Missing),
                ("cache", DirState::Ok),
                ("runtime", DirState::None),
            ],
        }
    }

    const FIXED_TEXT: &str = "\
Toolcrab 1.2.3 (release)
OS: macOS 15.1 (aarch64)
App: not running
Launch at login: on

Capabilities:
  tray              available
  pasteboard_watch  available
  source_app        limited (platform.limited.xwayland)
  capture_hiding    available
  synthetic_paste   available
  global_hotkeys    available
  media_keys        absent
  per_app_volume    available
  per_app_playback  available
  color_pick        available
  keep_awake        available
  system_sample     available
  gpu_sample        available
  processes         available
  overlay_windows   available
  global_pointer    available
  terminal          available
  output_level      available
  input_level       available
  input_choice      available
  homebrew          available
  launch_at_login   available
  app_boost         available
  delayed_boost     available
  app_output        available
  output_choice     available
  app_equalizer     available
  caret_position    available
  app_activation    available
  app_list          available
  system_sound      available
  selection_copy    available
  drag_out          available
  model_gpu         available
  translucency      available

Permissions (of this process):
  accessibility     missing
  microphone        granted
  launch_at_login   missing

Directories:
  config            ok
  data              ok
  state             missing
  cache             ok
  runtime           none
";

    #[test]
    fn the_text_of_fixed_facts_reads_line_by_line() {
        assert_eq!(text(&fixed()), FIXED_TEXT);
    }

    #[test]
    fn the_json_of_fixed_facts_has_the_same_words() {
        // Apart from the rest: one `json!` with every field reaches the macro recursion limit.
        let capabilities = json!({
            "tray": "available",
            "pasteboard_watch": "available",
            "source_app": "limited (platform.limited.xwayland)",
            "capture_hiding": "available",
            "synthetic_paste": "available",
            "global_hotkeys": "available",
            "media_keys": "absent",
            "per_app_volume": "available",
            "per_app_playback": "available",
            "color_pick": "available",
            "keep_awake": "available",
            "system_sample": "available",
            "gpu_sample": "available",
            "processes": "available",
            "overlay_windows": "available",
            "global_pointer": "available",
            "terminal": "available",
            "output_level": "available",
            "input_level": "available",
            "input_choice": "available",
            "homebrew": "available",
            "launch_at_login": "available",
            "app_boost": "available",
            "delayed_boost": "available",
            "app_output": "available",
            "output_choice": "available",
            "app_equalizer": "available",
            "caret_position": "available",
            "app_activation": "available",
            "app_list": "available",
            "system_sound": "available",
            "selection_copy": "available",
            "drag_out": "available",
            "model_gpu": "available",
            "translucency": "available",
        });
        assert_eq!(
            json(&fixed()),
            json!({
                "version": "1.2.3",
                "profile": "release",
                "os": "macOS",
                "os_version": "15.1",
                "arch": "aarch64",
                "app": "not running",
                "launch_at_login": "on",
                "capabilities": capabilities,
                "permissions": {
                    "accessibility": "missing",
                    "microphone": "granted",
                    "launch_at_login": "missing",
                },
                "directories": {
                    "config": "ok",
                    "data": "ok",
                    "state": "missing",
                    "cache": "ok",
                    "runtime": "none",
                },
            })
        );
    }

    #[test]
    fn every_capability_field_is_reported() {
        let facts = fixed();
        let report = json(&facts);
        let listed = report["capabilities"].as_object().unwrap();
        assert_eq!(listed.len(), facts.capabilities.entries().len());
        for (name, _) in facts.capabilities.entries() {
            assert!(listed.contains_key(name), "{name}");
            assert!(text(&facts).contains(&format!("\n  {name} ")), "{name}");
        }
    }

    #[test]
    fn the_interface_checks_show_under_the_capabilities_where_there_are_some() {
        let mut facts = fixed();
        assert!(!text(&facts).contains("default_device"), "none on this OS");
        facts.interfaces = vec![
            ("default_device", "absent (IPolicyConfig: no interface)"),
            ("app_device", "available (IAudioPolicyConfig 21H2)"),
        ];
        assert!(
            text(&facts).contains(
                "  drag_out          available\n  model_gpu         available\n  translucency      available\n  default_device    absent (IPolicyConfig: no interface)\n  app_device        available (IAudioPolicyConfig 21H2)\n\nPermissions"
            ),
            "{}",
            text(&facts)
        );
        assert_eq!(
            json(&facts)["capabilities"]["default_device"],
            "absent (IPolicyConfig: no interface)"
        );
    }

    #[test]
    fn every_support_permission_app_and_dir_state_has_its_word() {
        assert_eq!(support_word(Support::Available), "available");
        assert_eq!(support_word(Support::Absent), "absent");
        assert_eq!(
            support_word(Support::Limited("platform.limited.portal")),
            "limited (platform.limited.portal)"
        );
        assert_eq!(permission_word(Permission::Granted), "granted");
        assert_eq!(
            permission_word(Permission::Missing { can_request: false }),
            "missing"
        );
        assert_eq!(permission_word(Permission::NotNeeded), "not applicable");
        assert_eq!(app_word(AppState::Running), "running");
        assert_eq!(app_word(AppState::NoAnswer), "not answering");
        assert_eq!(dir_word(DirState::Unknown), "unknown");
        let mut facts = fixed();
        facts.debug = true;
        facts.app = AppState::Running;
        facts.permissions[0].1 = Permission::NotNeeded;
        let text = text(&facts);
        assert!(text.starts_with("Toolcrab 1.2.3 (debug)\n"), "{text}");
        assert!(text.contains("\nApp: running\n"), "{text}");
        assert!(
            text.contains("\n  accessibility     not applicable\n"),
            "{text}"
        );
        assert_eq!(json(&facts)["profile"], "debug");
    }

    #[test]
    fn the_permissions_are_those_the_os_asks_for_in_the_text_and_the_json() {
        let read = |need| match need {
            Need::Accessibility => Permission::Granted,
            Need::Microphone => Permission::NotNeeded,
            Need::LaunchAtLogin => Permission::Missing { can_request: true },
            Need::Notifications => Permission::Missing { can_request: false },
        };
        for (os, rows) in [
            (
                "macos",
                &[
                    ("accessibility", "granted"),
                    ("microphone", "not applicable"),
                    ("launch_at_login", "missing"),
                    ("notifications", "missing"),
                ][..],
            ),
            (
                "windows",
                &[
                    ("microphone", "not applicable"),
                    ("launch_at_login", "missing"),
                ],
            ),
            (
                "linux",
                &[("accessibility", "granted"), ("launch_at_login", "missing")],
            ),
            ("freebsd", &[]),
        ] {
            let mut facts = fixed();
            facts.permissions = permission_states(os, read);
            let lines: String = rows
                .iter()
                .map(|(name, word)| format!("  {name:<17} {word}\n"))
                .collect();
            assert!(
                text(&facts).contains(&format!(
                    "\nPermissions (of this process):\n{lines}\nDirectories:"
                )),
                "{os}: {}",
                text(&facts)
            );
            let want: Map<String, Value> = rows
                .iter()
                .map(|(name, word)| (name.to_string(), json!(word)))
                .collect();
            assert_eq!(json(&facts)["permissions"], Value::Object(want), "{os}");
        }
    }

    #[test]
    fn on_windows_the_microphone_reads_granted_or_missing_by_its_switches() {
        use toolcrab_platform::windows::settings::microphone;
        for (switch, word) in [("Allow", "granted"), ("Deny", "missing")] {
            let read = microphone(&[Some(switch.into()), None, Some("Allow".into())]);
            let mut facts = fixed();
            facts.permissions = permission_states("windows", |need| {
                need.listed(
                    "windows",
                    match need {
                        Need::Microphone => read,
                        _ => Permission::Granted,
                    },
                )
            });
            assert!(
                text(&facts).contains(&format!("\n  microphone        {word}\n")),
                "{switch}: {}",
                text(&facts)
            );
            assert_eq!(json(&facts)["permissions"]["microphone"], word, "{switch}");
        }
    }

    #[test]
    fn start_at_login_reads_as_a_permission_only_while_the_system_keeps_it_off() {
        use crate::login_item::item_permission;
        assert_eq!(
            item_permission(Some(LoginItem::On { stale: false })),
            Permission::Granted
        );
        assert!(item_permission(Some(LoginItem::OffBySystem)).is_missing());
        for not_asked in [Some(LoginItem::Off), None] {
            assert_eq!(
                item_permission(not_asked),
                Permission::NotNeeded,
                "{not_asked:?}"
            );
        }
    }

    #[test]
    fn every_login_item_state_has_its_word_in_the_text_and_the_json() {
        let cases = [
            (Some(LoginItem::On { stale: false }), "on"),
            (Some(LoginItem::On { stale: true }), "on, for another path"),
            (Some(LoginItem::Off), "off"),
            (Some(LoginItem::OffBySystem), "off in the system's settings"),
            (None, "unknown"),
        ];
        for (item, word) in cases {
            let mut facts = fixed();
            facts.login_item = item;
            assert!(
                text(&facts).contains(&format!("\nLaunch at login: {word}\n")),
                "{item:?}"
            );
            assert_eq!(json(&facts)["launch_at_login"], word);
        }
        assert_eq!(
            facts(AppState::NotRunning).login_item,
            None,
            "never in a test build"
        );
    }

    #[test]
    fn an_unknown_os_version_reads_unknown() {
        let mut facts = fixed();
        facts.os_version = None;
        assert!(text(&facts).contains("\nOS: macOS unknown (aarch64)\n"));
        assert_eq!(json(&facts)["os_version"], "unknown");
    }

    #[test]
    fn the_linux_session_is_reported_only_when_given() {
        let mut facts = fixed();
        assert!(!text(&facts).contains("Session:"));
        assert!(json(&facts).get("session").is_none());

        facts.os = "Linux";
        facts.session = Some(Session {
            protocol: Protocol::Wayland,
            desktop: Desktop::Gnome,
            xwayland: true,
        });
        let text_report = text(&facts);
        assert!(
            text_report.contains(
                "\nSession: Wayland\nDesktop: GNOME\nXWayland: likely\nApp: not running\n"
            ),
            "{text_report}"
        );
        assert_eq!(
            json(&facts)["session"],
            json!({ "type": "Wayland", "desktop": "GNOME", "xwayland": "likely" })
        );

        facts.session = Some(Session {
            protocol: Protocol::Unknown,
            desktop: Desktop::Other("Budgie".into()),
            xwayland: false,
        });
        assert!(text(&facts).contains("\nSession: unknown\nDesktop: Budgie\nXWayland: unlikely\n"));
        facts.session = Some(Session {
            protocol: Protocol::X11,
            desktop: Desktop::Unknown,
            xwayland: false,
        });
        assert_eq!(
            json(&facts)["session"],
            json!({ "type": "X11", "desktop": "unknown", "xwayland": "unlikely" })
        );
    }

    #[test]
    fn folders_are_ok_missing_or_none_by_presence() {
        let dirs = AppDirs {
            config: PathBuf::from("/c"),
            data: PathBuf::from("/d"),
            state: PathBuf::from("/s"),
            cache: PathBuf::from("/k"),
            runtime: None,
        };
        let present = |path: &Path| path == Path::new("/c") || path == Path::new("/k");
        assert_eq!(
            dir_states(&dirs, present),
            [
                ("config", DirState::Ok),
                ("data", DirState::Missing),
                ("state", DirState::Missing),
                ("cache", DirState::Ok),
                ("runtime", DirState::None),
            ]
        );
        let with_runtime = AppDirs {
            runtime: Some(PathBuf::from("/r")),
            ..dirs
        };
        assert_eq!(
            dir_states(&with_runtime, |_| true)[4],
            ("runtime", DirState::Ok)
        );
        assert_eq!(
            dir_states(&with_runtime, |_| false)[4],
            ("runtime", DirState::Missing)
        );
    }

    /// Every key and string of `value`, one per line, unescaped.
    fn strings(value: &Value) -> String {
        match value {
            Value::String(text) => format!("{text}\n"),
            Value::Object(map) => map
                .iter()
                .map(|(key, value)| format!("{key}\n{}", strings(value)))
                .collect(),
            Value::Array(items) => items.iter().map(strings).collect(),
            _ => String::new(),
        }
    }

    #[test]
    fn the_report_of_this_machine_names_no_user_or_home() {
        let facts = facts(AppState::NotRunning);
        let reports = [text(&facts), strings(&json(&facts))];
        let env = |names: &[&str]| -> Vec<String> {
            names
                .iter()
                .filter_map(|name| std::env::var(name).ok())
                .filter(|value| !value.is_empty())
                .collect()
        };
        let homes = env(&["HOME", "USERPROFILE"]);
        let mut users = env(&["USER", "USERNAME", "LOGNAME"]);
        users.extend(toolcrab_platform::user_name());
        for report in &reports {
            for home in homes.iter().filter(|home| home.len() > 1) {
                assert!(
                    !report.contains(home.as_str()),
                    "the home folder in:\n{report}"
                );
            }
            for root in ["/Users/", "/home/", r"\Users\"] {
                assert!(!report.contains(root), "a home path in:\n{report}");
            }
            // Whole words only: a short user name may be part of an ordinary word.
            let words: Vec<&str> = report
                .split(|c: char| !(c.is_alphanumeric() || "._-".contains(c)))
                .collect();
            for user in &users {
                assert!(
                    !words.contains(&user.as_str()),
                    "the user name in:\n{report}"
                );
            }
        }
        assert!(
            !homes.is_empty() || !users.is_empty(),
            "nothing to look for"
        );
    }
}
