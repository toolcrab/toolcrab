//! The tray menu as a Win32 popup menu: each action gets a command id from its place, so the
//! id `TrackPopupMenuEx` returns names the item.

use crate::TrayMenuItem;

/// One entry of the native menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    /// `command` is never 0, which the menu returns when nothing was chosen.
    Item {
        command: u32,
        label: String,
    },
    Separator,
}

/// The native entries for `items`.
pub fn entries(items: &[TrayMenuItem]) -> Vec<Entry> {
    items
        .iter()
        .enumerate()
        .map(|(index, item)| match item {
            TrayMenuItem::Separator => Entry::Separator,
            TrayMenuItem::Action { title, .. } => Entry::Item {
                command: command(index),
                label: label(title),
            },
        })
        .collect()
}

/// The id of the action chosen as `command` in the menu built from `items`; `None` for 0 (the
/// menu was dismissed) or an id no action has.
pub fn chosen(items: &[TrayMenuItem], command: u32) -> Option<&str> {
    let position = isize::try_from(command).ok()? - 1;
    crate::menu_choice(items, position)
}

fn command(index: usize) -> u32 {
    u32::try_from(index).map_or(u32::MAX, |index| index.saturating_add(1))
}

/// `title` as a menu label, where a single `&` marks the access key and `&&` shows one.
fn label(title: &str) -> String {
    title.replace('&', "&&")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn action(id: &str, title: &str) -> TrayMenuItem {
        TrayMenuItem::Action {
            id: id.into(),
            title: title.into(),
        }
    }

    fn menu() -> Vec<TrayMenuItem> {
        vec![
            action("settings", "Settings…"),
            TrayMenuItem::Separator,
            action("quit", "Quit Toolcrab"),
        ]
    }

    #[test]
    fn actions_get_their_place_plus_one_and_separators_stay() {
        assert_eq!(
            entries(&menu()),
            vec![
                Entry::Item {
                    command: 1,
                    label: "Settings…".into()
                },
                Entry::Separator,
                Entry::Item {
                    command: 3,
                    label: "Quit Toolcrab".into()
                },
            ]
        );
        assert!(entries(&[]).is_empty());
    }

    #[test]
    fn an_ampersand_shows_instead_of_marking_a_key() {
        let entries = entries(&[action("a", "Tools & more &&")]);
        assert_eq!(
            entries,
            vec![Entry::Item {
                command: 1,
                label: "Tools && more &&&&".into()
            }]
        );
    }

    #[test]
    fn the_chosen_command_names_its_action_and_nothing_else_does() {
        let menu = menu();
        assert_eq!(chosen(&menu, 1), Some("settings"));
        assert_eq!(chosen(&menu, 3), Some("quit"));
        assert_eq!(chosen(&menu, 0), None, "dismissed");
        assert_eq!(chosen(&menu, 2), None, "a separator");
        assert_eq!(chosen(&menu, 4), None, "past the end");
        assert_eq!(chosen(&menu, u32::MAX), None);
    }

    #[test]
    fn every_command_round_trips_to_its_item() {
        let menu = menu();
        for entry in entries(&menu) {
            if let Entry::Item { command, .. } = entry {
                assert!(chosen(&menu, command).is_some());
            }
        }
    }
}
