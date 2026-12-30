//! What an update or a move of the app left beside it.

use std::io;
use std::path::{Path, PathBuf};

use toolcrab_update::bundle;
use toolcrab_update::service::{PREPARED_PREFIX, is_prepared};

use super::program::target;
use super::quit::Outside;
use super::run::sentence;
use crate::agents::{Os, System};

/// A file or folder beside the app that an update or a move made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Leftover {
    /// With `*` for the names that are not known, when it is [`Fate::Unknown`].
    pub path: PathBuf,
    pub fate: Fate,
}

/// What an uninstall does with a leftover.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fate {
    /// An app that was installed goes to the Trash.
    Trash,
    /// A download, or a new app that was never in place, is deleted.
    Delete,
    /// It stays, because it may be the only copy of an installed app.
    Keep,
    /// The folder could not be listed, for this reason, as a sentence.
    Unknown(String),
}

/// What is left beside the app that has the program `cli`: the hidden apps by name, then the prepared
/// files, sorted. `None` for a copy that is neither an app bundle on macOS nor an AppImage. Changes nothing. Blocking.
///
/// Decision record: `docs/adr/0138-uninstall-quits-the-app-first.md`.
pub fn leftovers(
    os: Os,
    system: &dyn System,
    outside: &dyn Outside,
    cli: &Path,
) -> Option<Vec<Leftover>> {
    let target = target(os, outside, cli)?;
    let folder = target.parent()?;
    let mut found = Vec::new();
    if os == Os::Mac {
        let of_target = if system.exists(&target) {
            Fate::Trash
        } else {
            Fate::Keep
        };
        let shared = folder.join(bundle::SHARED_HIDDEN_NAME);
        let hidden = [(bundle::hidden(&target), of_target), (shared, Fate::Keep)];
        let hidden = hidden.into_iter().filter(|(path, _)| system.exists(path));
        found.extend(hidden.map(|(path, fate)| Leftover { path, fate }));
    }
    match outside.names_in(folder) {
        Ok(mut names) => {
            names.retain(|name| is_prepared(name));
            names.sort();
            found.extend(names.into_iter().map(|name| Leftover {
                path: folder.join(name),
                fate: Fate::Delete,
            }));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => found.push(Leftover {
            path: folder.join(format!("{PREPARED_PREFIX}*")),
            fate: Fate::Unknown(sentence(&error.to_string())),
        }),
    }
    Some(found)
}
