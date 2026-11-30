//! The attention model: things the user should act on, from several producers. Unlike the
//! island's notices, they stay until their cause is gone and lead somewhere (`Target`).

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Warning,
    Error,
}

/// What choosing an item does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// Opens a tool (a feature id) in the main window.
    Tool(&'static str),
    /// Shows the system's Accessibility prompt.
    RequestAccessibility,
    /// Asks for the app's permission with this id (`permissions::Need::id`): its prompt, else
    /// its settings.
    RequestPermission(&'static str),
    /// Shows the copy of the config file that failed to load in Finder; the item goes away.
    RevealConfigCopy,
    /// Shows the copy kept of the config file before a migration in Finder; the item goes away.
    RevealMigratedCopy,
    /// Opens the Settings page with this id (`window.open --page`), such as `agents`, where the
    /// user answers an agent's question.
    SettingsPage(&'static str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// The feature (or app part) that produced it.
    pub source: &'static str,
    /// Stable for `attention.list`: what the item says, such as `homebrew.updates`; its text
    /// is the key `attention.<id>`.
    pub id: &'static str,
    /// How many of the thing there are (updates, copies), for an item that counts.
    pub count: Option<u64>,
    /// A file name the text names (`%{file}`).
    pub file: Option<String>,
    /// The key of the agent the text names (`%{agent}`); its name is resolved per language.
    pub agent: Option<String>,
    pub severity: Severity,
    /// In the current language; the items are made again for each draw (`current`).
    pub text: String,
    pub target: Target,
}

/// The items of every source, in the order the sources first gave some.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Attention {
    items: Vec<Item>,
}

impl Attention {
    /// Replaces every item of `source` with `items` (none: the source has nothing now). A
    /// source keeps its place; a new one goes last. Items of another source in `items` are
    /// ignored.
    pub fn set(&mut self, source: &'static str, items: Vec<Item>) {
        let items: Vec<Item> = items.into_iter().filter(|i| i.source == source).collect();
        match self.items.iter().position(|item| item.source == source) {
            Some(at) => {
                self.items.retain(|item| item.source != source);
                let at = at.min(self.items.len());
                self.items.splice(at..at, items);
            }
            None => self.items.extend(items),
        }
    }

    pub fn items(&self) -> &[Item] {
        &self.items
    }

    pub fn count(&self) -> usize {
        self.items.len()
    }

    /// The highest severity, `None` without items.
    pub fn worst(&self) -> Option<Severity> {
        self.items.iter().map(|item| item.severity).max()
    }
}
