//! The program itself: where this copy is and who may remove it.

use std::path::{Path, PathBuf};

use toolcrab_platform::{Pid, bundle_of};
use toolcrab_update::install::Install;

use super::plan::Keep;
use super::quit::Outside;
use crate::agents::{Os, System};

/// This copy of Toolcrab on the disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Program {
    /// The app bundle, the AppImage or the program file.
    pub path: PathBuf,
    pub end: End,
}

impl Program {
    /// The same copy when an earlier step of the run failed: it stays, whoever may remove it, so that
    /// the uninstall can run again.
    ///
    /// Decision record: `docs/adr/0138-uninstall-quits-the-app-first.md`.
    pub fn after_a_failure(self) -> Self {
        let end = match self.end {
            End::Gone => End::Gone,
            End::Trash | End::Delete | End::Keep(_) => End::Keep(Keep::StepFailed),
        };
        Program { end, ..self }
    }
}

/// What an uninstall does with the program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    Trash,
    Delete,
    /// It is not there any more.
    Gone,
    /// Toolcrab does not remove it, for this reason.
    Keep(Keep),
}

/// What becomes of the copy that has the program `cli`; `None` for one that the Windows installer put
/// there, because its own uninstaller removes it. Changes nothing. Blocking.
///
/// Decision record: `docs/adr/0138-uninstall-quits-the-app-first.md`.
pub fn program(os: Os, system: &dyn System, outside: &dyn Outside, cli: &Path) -> Option<Program> {
    let install = outside.install();
    let target = target(os, outside, cli);
    let end = match (&install, &target) {
        (Install::WindowsInstaller, _) => return None,
        (Install::Deb, _) => End::Keep(Keep::Package),
        (Install::MacApp(_) | Install::AppImage(_), Some(path)) if !system.exists(path) => {
            End::Gone
        }
        (Install::MacApp(_), Some(_)) => End::Trash,
        (Install::AppImage(_), Some(_)) => End::Delete,
        (Install::MacApp(_) | Install::AppImage(_), None) | (Install::Unmanaged, _) => {
            End::Keep(Keep::Unmanaged)
        }
    };
    let path = target.unwrap_or_else(|| cli.to_path_buf());
    Some(Program { path, end })
}

/// The app bundle on macOS or the AppImage that the program `cli` is in; `None` outside both.
pub fn target(os: Os, outside: &dyn Outside, cli: &Path) -> Option<PathBuf> {
    match os {
        Os::Mac => bundle_of(cli),
        Os::Linux => {
            outside.appimage(Pid(std::process::id()))?;
            Some(cli.to_path_buf())
        }
        Os::Windows => None,
    }
}
