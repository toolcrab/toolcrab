//! What the launcher can open, how a typed text finds it, in which order it is shown, and the
//! thread that lists and opens it. Must not import gpui.

pub mod files;
pub mod fold;
pub mod launcher;
pub mod rank;
pub mod score;
mod translit;
pub mod usage;

use std::path::Path;

/// Where an item comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SourceId {
    /// The installed apps.
    Apps,
    /// Toolcrab's own actions. They come from the UI and are run there: [`launcher::Launcher`]
    /// neither lists nor opens them, it only counts them.
    Actions,
}

/// One thing the launcher can open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub source: SourceId,
    /// The stable identity: for an app the text form of its [`toolcrab_platform::AppId`], for an
    /// action [`action_key`]. Opaque here; the usage is stored under it.
    pub key: String,
    /// The name shown to the user.
    pub title: String,
    /// Other names the item is found by; never shown.
    pub keywords: Vec<String>,
}

/// The [`Item::key`] of the action `id`.
pub fn action_key(id: &str) -> String {
    format!("action:{id}")
}

/// What the key of a file begins with; no [`toolcrab_platform::AppId`] and no action has it.
pub(crate) const FILE_KEY: &str = "file:";

/// The key the uses of the file at `path` are counted under; `None` for a path that is not
/// Unicode, whose uses are not counted.
pub fn file_key(path: &Path) -> Option<String> {
    path.to_str().map(|path| format!("{FILE_KEY}{path}"))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn action_item(id: &str, title: &str) -> Item {
        Item {
            source: SourceId::Actions,
            ..item(&action_key(id), title, &[])
        }
    }

    pub(crate) fn item(key: &str, title: &str, keywords: &[&str]) -> Item {
        Item {
            source: SourceId::Apps,
            key: key.into(),
            title: title.into(),
            keywords: keywords.iter().map(|word| word.to_string()).collect(),
        }
    }
}
