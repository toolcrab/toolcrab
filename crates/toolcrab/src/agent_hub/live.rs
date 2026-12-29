//! The app's side of the Claude Code bridge: whether it is in Claude Code's settings (read,
//! installed and removed in the background: [`ClaudeLink`]) and the status it reports
//! ([`ClaudeLive`], in memory only, expired on a timer). Two entities, so a report redraws only
//! what shows it.

use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::{App, AppContext, Context, Entity, Global};

use super::claude::{Event, Live};
use crate::agent_log::unix_now;
use crate::agents::config_file::FileError;
use crate::agents::connect::Owner;
use crate::agents::status_bridge::{self, Bridge, Found, SAVED_FILE};
use crate::agents::{Os, RealSystem, System};
use crate::settings_window::AgentsModel;
use crate::settings_window::agent_rows::{bridge_removal_text, file_text};
use crate::settings_window::agents_page::cli_path;

/// How often the live status drops what expired and redraws its "resets in".
const TICK: Duration = Duration::from_secs(30);

/// Whether the bridge is installed, and the operation on it.
#[derive(Default)]
pub(crate) struct ClaudeLink {
    /// The last read: `None` before the first one finished.
    pub found: Option<Result<Found, String>>,
    /// An install or removal runs.
    pub working: bool,
    /// The last install's or removal's error.
    pub error: Option<String>,
    /// "Show what will change" is open.
    pub preview_open: bool,
    started: bool,
}

/// The status the bridge reported.
#[derive(Default)]
pub(crate) struct ClaudeLive {
    pub live: Live,
    ticking: bool,
}

struct Shared {
    link: Entity<ClaudeLink>,
    live: Entity<ClaudeLive>,
}

impl Global for Shared {}

fn shared(cx: &mut App) -> &Shared {
    if cx.try_global::<Shared>().is_none() {
        let link = cx.new(|_| ClaudeLink::default());
        let live = cx.new(|_| ClaudeLive::default());
        cx.set_global(Shared { link, live });
    }
    cx.global::<Shared>()
}

/// The app's bridge state, made on first use.
pub(crate) fn link(cx: &mut App) -> Entity<ClaudeLink> {
    shared(cx).link.clone()
}

/// The bridge state when it was made.
pub(crate) fn existing_link(cx: &App) -> Option<Entity<ClaudeLink>> {
    cx.try_global::<Shared>().map(|shared| shared.link.clone())
}

/// The app's live status, made on first use.
pub(crate) fn live(cx: &mut App) -> Entity<ClaudeLive> {
    shared(cx).live.clone()
}

/// The live status when it was made.
pub(crate) fn existing_live(cx: &App) -> Option<Entity<ClaudeLive>> {
    cx.try_global::<Shared>().map(|shared| shared.live.clone())
}

/// Where the user's own status line is kept while the bridge is on.
pub(crate) fn saved_path() -> Result<PathBuf, FileError> {
    toolcrab_platform::app_dirs()
        .map(|dirs| dirs.data.join(SAVED_FILE))
        .map_err(|_| FileError::NoPath)
}

impl ClaudeLink {
    /// Reads the settings unless that was started.
    pub(crate) fn start(&mut self, cx: &mut Context<Self>) {
        if !self.started {
            self.check(cx);
        }
    }

    /// Reads the settings again for a tab just shown, unless an install or removal runs (it
    /// reads them when done).
    pub(crate) fn refresh(&mut self, cx: &mut Context<Self>) {
        if !self.working {
            self.check(cx);
        }
    }

    /// Reads whether the bridge is installed, in the background.
    pub(crate) fn check(&mut self, cx: &mut Context<Self>) {
        self.read(false, cx);
    }

    /// Reads the settings, then installs when the bridge is stale (never when it is off or
    /// on), unless an install or removal runs.
    pub(crate) fn update_stale(&mut self, cx: &mut Context<Self>) {
        self.read(true, cx);
    }

    fn read(&mut self, update_stale: bool, cx: &mut Context<Self>) {
        self.started = true;
        let busy_at_start = self.working;
        cx.spawn(async move |link, cx| {
            let found = cx
                .background_executor()
                .spawn(async { look(Os::CURRENT, &RealSystem, cli_path()) })
                .await;
            let _ = link.update(cx, |link, cx| {
                if matches!(&found, Ok(found) if found.bridge == Bridge::Off)
                    && let Some(agents) = AgentsModel::existing(cx)
                {
                    agents.update(cx, AgentsModel::bridge_gone);
                }
                link.found = Some(found);
                cx.notify();
                let stale = matches!(&link.found, Some(Ok(found)) if found.bridge == Bridge::Stale);
                let wanted = super::bridge_with_connect(cx);
                if update_stale && should_update(stale, wanted, busy_at_start, link.working) {
                    link.run(true, cx);
                }
            });
        })
        .detach();
    }

    /// Installs (`install`) or removes the bridge in the background, then reads it again; ignored
    /// while one runs. When that worked, it remembers the choice ([`super::store_usage_choice`]).
    pub(crate) fn run(&mut self, install: bool, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        self.working = true;
        self.error = None;
        cx.notify();
        cx.spawn(async move |link, cx| {
            let done = cx
                .background_executor()
                .spawn(async move {
                    let saved = saved_path()?;
                    change(Os::CURRENT, &RealSystem, cli_path(), &saved, install)
                })
                .await;
            let _ = link.update(cx, |link, cx| {
                link.working = false;
                if done.is_ok() {
                    super::store_usage_choice(install, cx);
                }
                let text = if install {
                    file_text
                } else {
                    bridge_removal_text
                };
                link.error = done.err().map(|error| text(&error));
                if install {
                    link.preview_open = false;
                }
                link.check(cx);
            });
        })
        .detach();
    }
}

/// [`status_bridge::check`] with the error as the text for the screen; logs a file that could not
/// be read. Blocking.
fn look(os: Os, system: &dyn System, cli: &str) -> Result<Found, String> {
    status_bridge::check(os, system, cli)
        .inspect_err(FileError::log)
        .map_err(|error| file_text(&error))
}

/// Installs (`install`) or removes the bridge; logs a file that could not be read or written.
/// Blocking.
fn change(
    os: Os,
    system: &dyn System,
    cli: &str,
    saved: &Path,
    install: bool,
) -> Result<(), FileError> {
    if install {
        status_bridge::install(os, system, cli, saved)
    } else {
        status_bridge::remove(os, system, saved, Owner::Any)
    }
    .inspect_err(FileError::log)
}

/// Whether a read that ended installs the bridge for an update: it is `stale`, usage is still
/// `wanted` (a Remove stored otherwise meanwhile) and no install or removal ran when the read
/// started or runs now.
fn should_update(stale: bool, wanted: bool, busy_at_start: bool, busy_now: bool) -> bool {
    stale && wanted && !busy_at_start && !busy_now
}

impl ClaudeLive {
    /// Takes in a report and keeps the expiry timer running while anything is shown.
    pub(crate) fn apply(&mut self, event: Event, cx: &mut Context<Self>) {
        self.live.apply(event, unix_now());
        cx.notify();
        if self.ticking || self.live.is_empty() {
            return;
        }
        self.ticking = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                let more = this.update(cx, |this, cx| {
                    this.live.expire(unix_now());
                    cx.notify();
                    this.ticking = !this.live.is_empty();
                    this.ticking
                });
                if !more.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use std::io::ErrorKind;

    use toolcrab_core::testing::{capture_logs, logged_here};

    use super::*;
    use crate::agents::tests::{CLI, FakeSystem, unix_home};

    const SETTINGS: &str = "/home/me/.claude/settings.json";

    #[test]
    fn a_failed_read_or_change_of_the_bridge_is_logged_once_each() {
        capture_logs();
        let own_line = || unix_home().file(SETTINGS, r#"{"statusLine": {"command": "line.sh"}}"#);
        let saved = Path::new("/data/claude-status-line.json");
        let mut unread = own_line();
        unread.unreadable.insert(SETTINGS.into());
        let mut full = own_line();
        full.no_backup = Some(ErrorKind::StorageFull);
        let run = |system: &FakeSystem, install| change(Os::Linux, system, CLI, saved, install);

        assert!(look(Os::Linux, &own_line(), CLI).is_ok());
        assert_eq!(run(&own_line(), true), Ok(()));
        assert_eq!(logged_here(), [""; 0], "nothing failed");

        let shown = look(Os::Linux, &unread, CLI).unwrap_err();
        assert!(!shown.contains("permission denied"), "{shown}");
        assert!(run(&unread, true).is_err());
        assert!(run(&unread, false).is_err());
        assert!(run(&full, true).is_err());
        let logged = logged_here();
        assert_eq!(logged.len(), 4, "{logged:?}");
        for line in &logged[..3] {
            assert!(line.starts_with("cannot read "), "{line}");
        }
        assert!(logged[3].ends_with("raw detail"), "{logged:?}");
    }

    #[test]
    fn a_stale_read_installs_only_while_usage_is_wanted_and_nothing_ran() {
        assert!(should_update(true, true, false, false));
        assert!(!should_update(false, true, false, false), "not stale");
        assert!(
            !should_update(true, false, false, false),
            "Remove finished meanwhile"
        );
        assert!(
            !should_update(true, true, true, false),
            "an operation ran at the start"
        );
        assert!(
            !should_update(true, true, false, true),
            "an operation runs now"
        );
        assert!(!should_update(true, false, true, true));
    }
}
