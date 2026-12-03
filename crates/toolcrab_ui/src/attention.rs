//! The attention model: things the user should act on, from several producers. Unlike the
//! island's notices, they stay until their cause is gone and always lead somewhere (`Target`).
//! One button lists them all (in the open island, the popover and the main window); its look
//! and the look of each row come from the item's `Tone`.

use gpui::{App, ElementId, Styled};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{ActiveTheme, Sizable};

pub use toolcrab_core::notice::{Target, Tone};

use crate::Lucide;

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
    pub tone: Tone,
    /// In the current language; the items are made again for each draw (`current`).
    pub text: String,
    pub target: Target,
}

/// What tells an item apart from the others across draws: its source and id.
pub type Key = (&'static str, &'static str);

impl Item {
    pub fn key(&self) -> Key {
        (self.source, self.id)
    }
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

    /// The highest tone, `None` without items.
    pub fn highest(&self) -> Option<Tone> {
        self.items.iter().map(|item| item.tone).max()
    }
}

/// The icon of `tone`, each its own shape: a circled "i", a triangle, a circled cross.
pub fn icon(tone: Tone) -> Lucide {
    match tone {
        Tone::Info => Lucide::Info,
        Tone::Warning => Lucide::TriangleAlert,
        Tone::Error => Lucide::CircleX,
    }
}

/// The theme colour of `tone`: `info`, `warning`, `danger`.
pub fn colour(tone: Tone, cx: &App) -> gpui::Hsla {
    let theme = cx.theme();
    match tone {
        Tone::Info => theme.info,
        Tone::Warning => theme.warning,
        Tone::Error => theme.danger,
    }
}

/// The `Error` items of `items` not in `seen`, in their order: the island shows them as rows
/// when it opens.
pub fn unseen_errors(items: &[Item], seen: &[Key]) -> Vec<Item> {
    items
        .iter()
        .filter(|item| item.tone == Tone::Error && !seen.contains(&item.key()))
        .cloned()
        .collect()
}

/// One item as a row: its tone's icon and its text in the tone's colour; the caller adds the
/// click.
pub fn row(id: impl Into<ElementId>, item: &Item, cx: &App) -> Button {
    Button::new(id)
        .icon(icon(item.tone))
        .label(item.text.clone())
        .ghost()
        .small()
        .text_color(colour(item.tone, cx))
        .tab_stop(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(source: &'static str, id: &'static str, tone: Tone) -> Item {
        Item {
            source,
            id,
            count: None,
            file: None,
            agent: None,
            tone,
            text: id.into(),
            target: Target::Tool(source),
        }
    }

    fn model(items: &[Item]) -> Attention {
        let mut attention = Attention::default();
        for source in ["a", "b", "c"] {
            let of: Vec<Item> = items
                .iter()
                .filter(|i| i.source == source)
                .cloned()
                .collect();
            attention.set(source, of);
        }
        attention
    }

    #[test]
    fn the_tones_order_information_below_warnings_below_errors() {
        assert!(Tone::Info < Tone::Warning && Tone::Warning < Tone::Error);
    }

    #[test]
    fn the_button_takes_the_highest_tone_and_counts_every_item_of_every_source() {
        let none = model(&[]);
        assert_eq!((none.highest(), none.count()), (None, 0));
        let info = model(&[item("a", "1", Tone::Info), item("b", "2", Tone::Info)]);
        assert_eq!((info.highest(), info.count()), (Some(Tone::Info), 2));
        let warning = model(&[item("a", "1", Tone::Info), item("c", "2", Tone::Warning)]);
        assert_eq!(
            (warning.highest(), warning.count()),
            (Some(Tone::Warning), 2)
        );
        let error = model(&[
            item("a", "1", Tone::Error),
            item("a", "2", Tone::Warning),
            item("b", "3", Tone::Info),
        ]);
        assert_eq!((error.highest(), error.count()), (Some(Tone::Error), 3));
    }

    #[test]
    fn each_tone_has_its_own_icon() {
        let names: Vec<String> = [Tone::Info, Tone::Warning, Tone::Error]
            .into_iter()
            .map(|tone| format!("{:?}", icon(tone)))
            .collect();
        assert_eq!(names, ["Info", "TriangleAlert", "CircleX"]);
    }

    #[test]
    fn only_errors_not_seen_yet_open_as_rows_in_order() {
        assert!(unseen_errors(&[], &[]).is_empty());
        let items = [
            item("a", "info", Tone::Info),
            item("a", "warning", Tone::Warning),
            item("b", "first", Tone::Error),
            item("c", "second", Tone::Error),
        ];
        let ids = |rows: Vec<Item>| rows.into_iter().map(|i| i.id).collect::<Vec<_>>();
        assert_eq!(ids(unseen_errors(&items[..2], &[])), Vec::<&str>::new());
        assert_eq!(ids(unseen_errors(&items, &[])), ["first", "second"]);
        assert_eq!(ids(unseen_errors(&items, &[("b", "first")])), ["second"]);
        assert_eq!(
            ids(unseen_errors(&items, &[("c", "first")])),
            ["first", "second"],
            "a key is its source and id together"
        );
        assert!(unseen_errors(&items, &[("b", "first"), ("c", "second")]).is_empty());
    }
}
