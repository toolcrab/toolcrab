//! What the launcher can open, how a typed text finds it, in which order it is shown, and the
//! thread that lists and opens it. Must not import gpui.

pub mod fold;
pub mod launcher;
pub mod rank;
pub mod score;
pub mod usage;

/// Where an item comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SourceId {
    /// The installed apps.
    Apps,
}

/// One thing the launcher can open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub source: SourceId,
    /// The stable identity inside `source` (for an app: the text form of its `AppId`). Opaque
    /// here; the usage is stored under it.
    pub key: String,
    /// The name shown to the user.
    pub title: String,
    /// Other names the item is found by; never shown.
    pub keywords: Vec<String>,
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn item(key: &str, title: &str, keywords: &[&str]) -> Item {
        Item {
            source: SourceId::Apps,
            key: key.into(),
            title: title.into(),
            keywords: keywords.iter().map(|word| word.to_string()).collect(),
        }
    }
}
