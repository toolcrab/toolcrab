//! Things that want the user's attention, from several features: a pure model (`Attention`:
//! items by source, replaced as a whole), the producers (Homebrew updates or a failed check,
//! clipboard copies that look like passwords, a missing Accessibility permission, a config file that
//! could not be read), and the small warning button with a count that lists
//! them in a menu (in the popover's header row and the island's quick strip). Unlike the
//! island's `notice` channel, these stay until their cause is gone and lead somewhere.

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{Anchor, App, Context, Window, px};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::{ActiveTheme, IconName, Sizable};
use toolcrab_ui::{QuickItem, QuickKind, QuickShape, i18n, t, tn, tokens};

use crate::settings_window::SettingsPage;

pub const HOMEBREW: &str = toolcrab_homebrew::ID;
pub const ACCESSIBILITY: &str = "accessibility";
pub const CLIPBOARD: &str = "clipboard";
pub const SETTINGS: &str = "settings";
/// The id of the island's quick-strip item.
pub const QUICK_ID: &str = "attention";
/// The popover's header row while there are items.
pub const ROW_HEIGHT: f32 = tokens::ICON_BUTTON;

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
    #[allow(dead_code)]
    Settings(SettingsPage),
    /// Shows the system's Accessibility prompt.
    RequestAccessibility,
    /// Shows the copy of the config file that failed to load in Finder; the item goes away.
    RevealConfigCopy,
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

/// Homebrew's items: an error when the last check failed, else "N Homebrew updates" when
/// `show_updates` and there are any. `upgradable` is `None` while the feature is off.
pub fn homebrew_items(
    upgradable: Option<usize>,
    check_failed: bool,
    show_updates: bool,
) -> Vec<Item> {
    let Some(count) = upgradable else {
        return Vec::new();
    };
    let item = |id, count, severity, text: String| Item {
        source: HOMEBREW,
        id,
        count,
        file: None,
        severity,
        text,
        target: Target::Tool(HOMEBREW),
    };
    if check_failed {
        return vec![item(
            "homebrew.check_failed",
            None,
            Severity::Error,
            t!("attention.homebrew.check_failed"),
        )];
    }
    match count {
        0 => Vec::new(),
        _ if !show_updates => Vec::new(),
        count => vec![item(
            "homebrew.updates",
            Some(count as u64),
            Severity::Warning,
            tn!("attention.homebrew.updates", count as u64),
        )],
    }
}

/// The clipboard's item while `likely` entries are marked as likely passwords and `signal`
/// (`SecretSettings::signals_attention`): a count, never their text.
pub fn clipboard_items(likely: usize, signal: bool) -> Vec<Item> {
    if !signal || likely == 0 {
        return Vec::new();
    }
    vec![Item {
        source: CLIPBOARD,
        id: "clipboard.likely_passwords",
        count: Some(likely as u64),
        file: None,
        severity: Severity::Warning,
        text: tn!("attention.clipboard.likely_passwords", likely as u64),
        target: Target::Tool(CLIPBOARD),
    }]
}

/// The Accessibility item: while it is not granted and a feature that needs it is on.
pub fn accessibility_items(granted: bool, needed: bool) -> Vec<Item> {
    if granted || !needed {
        return Vec::new();
    }
    vec![Item {
        source: ACCESSIBILITY,
        id: "accessibility.missing",
        count: None,
        file: None,
        severity: Severity::Warning,
        text: t!("attention.accessibility.missing"),
        target: Target::RequestAccessibility,
    }]
}

/// The item for a config file that failed to load, naming its `copy`, until the user has looked
/// at the copy (`Target::RevealConfigCopy`); a later save does not clear it.
pub fn config_items(copy: Option<&std::path::Path>) -> Vec<Item> {
    let Some(copy) = copy else {
        return Vec::new();
    };
    let file = copy.file_name().map_or_else(
        || copy.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    );
    vec![Item {
        source: SETTINGS,
        id: "settings.config_broken",
        count: None,
        severity: Severity::Error,
        text: t!("attention.settings.config_broken", file = file),
        file: Some(file),
        target: Target::RevealConfigCopy,
    }]
}

/// Whether a running feature needs Accessibility: pasting a clipboard entry, or the media keys.
fn needs_accessibility(cx: &App) -> bool {
    let features = &cx.global::<crate::Features>().0;
    (features.is_running("clipboard") && crate::clipboard_settings(cx).paste_on_select)
        || features.is_running(crate::media::ID)
}

/// Every item now.
pub fn current(cx: &App) -> Attention {
    let mut attention = Attention::default();
    let homebrew = cx
        .try_global::<crate::homebrew::HomebrewUi>()
        .map(|ui| ui.0.read(cx).handle().shared().state());
    let failed = homebrew.is_some_and(|state| state.check_error.is_some());
    attention.set(
        HOMEBREW,
        homebrew_items(
            crate::homebrew::upgradable(cx),
            failed,
            crate::homebrew::homebrew_settings(cx).attention,
        ),
    );
    let likely = cx
        .try_global::<crate::ClipboardUi>()
        .map_or(0, |ui| ui.0.read(cx).likely_count());
    attention.set(
        CLIPBOARD,
        clipboard_items(
            likely,
            crate::clipboard_settings(cx)
                .secret_settings()
                .signals_attention(),
        ),
    );
    attention.set(
        SETTINGS,
        config_items(crate::settings::broken_copy(cx).as_deref()),
    );
    attention.set(
        ACCESSIBILITY,
        accessibility_items(
            toolcrab_platform::accessibility_granted(),
            needs_accessibility(cx),
        ),
    );
    attention
}

/// The text of `item` in `locale`, from its id and count; `attention.list` gives the English.
pub fn text_in(item: &Item, locale: &str) -> String {
    let key = format!("attention.{}", item.id);
    let file = item.file.as_deref().unwrap_or_default();
    let args: &[(&str, &dyn std::fmt::Display)] = &[("file", &file)];
    match item.count {
        Some(count) => i18n::plural_in(locale, &key, count, args),
        None => i18n::text_in(locale, &key, args),
    }
}

/// `attention.list`: every item with its id, source, severity, count and English text, in the
/// indicator's order.
pub fn listing(attention: &Attention) -> serde_json::Value {
    let items: Vec<serde_json::Value> = attention
        .items()
        .iter()
        .map(|item| {
            serde_json::json!({
                "id": item.id,
                "source": item.source,
                "severity": match item.severity {
                    Severity::Warning => "warning",
                    Severity::Error => "error",
                },
                "count": item.count,
                "text": text_in(item, i18n::SOURCE),
            })
        })
        .collect();
    serde_json::json!({ "count": items.len(), "items": items })
}

/// The popover's extra height for `count` items: its header row, or nothing.
pub fn header_height(count: usize) -> f32 {
    if count == 0 {
        0.0
    } else {
        ROW_HEIGHT + tokens::GAP
    }
}

/// Runs what an item leads to.
pub fn run(target: Target, cx: &mut App) {
    match target {
        Target::Tool(id) => crate::main_window::show_tool(id, cx),
        Target::Settings(page) => crate::main_window::show_settings(page, cx),
        Target::RequestAccessibility => {
            toolcrab_platform::request_accessibility();
        }
        Target::RevealConfigCopy => {
            if let Some(copy) = crate::settings::broken_copy(cx)
                && let Err(error) = toolcrab_platform::reveal_in_file_manager(&copy)
            {
                eprintln!("toolcrab: cannot show {}: {error:#}", copy.display());
            }
            crate::settings::forget_broken_copy(cx);
        }
    }
}

/// The button's tooltip for `count` items.
fn tooltip(count: usize) -> String {
    tn!("attention.button.tooltip", count as u64)
}

/// Closes the panel the button sits in after a choice.
pub type Done = Rc<dyn Fn(&mut Window, &mut App)>;

/// The warning icon with the count, `height` points tall and `width` wide (`None`: as needed);
/// a click lists the items, choosing one runs it.
pub fn button(
    id: &'static str,
    attention: &Attention,
    (height, width): (f32, Option<f32>),
    done: Done,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let color = match attention.worst() {
        Some(Severity::Error) => theme.danger,
        _ => theme.warning,
    };
    let count = attention.count();
    let items = attention.items().to_vec();
    Button::new(id)
        .icon(IconName::TriangleAlert)
        .label(i18n::count(count as u64))
        .ghost()
        .xsmall()
        .h(px(height))
        .when_some(width, |button, width| button.w(px(width)))
        .text_color(color)
        .tab_stop(true)
        .tooltip(toolcrab_ui::tooltip::text(tooltip(count)))
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
            items.iter().fold(menu, |menu, item| {
                let target = item.target;
                let done = done.clone();
                let icon = match item.severity {
                    Severity::Warning => IconName::TriangleAlert,
                    Severity::Error => IconName::CircleAlert,
                };
                menu.item(PopupMenuItem::new(item.text.clone()).icon(icon).on_click(
                    move |_, window, cx| {
                        run(target, cx);
                        done(window, cx);
                    },
                ))
            })
        })
}

/// The island's quick item: the same button, redrawn with the items of the moment.
pub fn quick_item(cx: &mut App) -> QuickItem {
    QuickItem {
        id: QUICK_ID,
        title_key: toolcrab_ui::key!("attention.quick.title"),
        view: cx.new(|_| QuickButton).into(),
        shape: quick_shape(),
    }
}

/// The quick item's shape: a group of its own, an icon and a short count.
pub fn quick_shape() -> QuickShape {
    QuickShape {
        kind: QuickKind::Group,
        width: 2.0 * tokens::QUICK_TOGGLE_WIDTH,
    }
}

struct QuickButton;

impl Render for QuickButton {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let attention = current(cx);
        button(
            "island-attention",
            &attention,
            (tokens::QUICK_ITEM_HEIGHT, Some(quick_shape().width)),
            Rc::new(|_, cx| crate::island::collapse(cx)),
            cx,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_listing_is_empty_without_items_and_counts_in_english() {
        assert_eq!(
            listing(&Attention::default()),
            serde_json::json!({ "count": 0, "items": [] })
        );
        let mut attention = Attention::default();
        attention.set(HOMEBREW, homebrew_items(Some(0), false, true));
        attention.set(CLIPBOARD, clipboard_items(0, true));
        assert_eq!(
            listing(&attention)["count"],
            0,
            "zero updates and copies give no item"
        );

        attention.set(HOMEBREW, homebrew_items(Some(1), false, true));
        let one = listing(&attention);
        assert_eq!(
            one["items"],
            serde_json::json!([{
                "id": "homebrew.updates",
                "source": "homebrew",
                "severity": "warning",
                "count": 1,
                "text": "1 Homebrew update",
            }])
        );

        attention.set(HOMEBREW, homebrew_items(Some(12), false, true));
        attention.set(CLIPBOARD, clipboard_items(3, true));
        attention.set(ACCESSIBILITY, accessibility_items(false, true));
        let several = listing(&attention);
        assert_eq!(several["count"], 3);
        let ids: Vec<&str> = several["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["id"].as_str().unwrap())
            .collect();
        assert_eq!(
            ids,
            [
                "homebrew.updates",
                "clipboard.likely_passwords",
                "accessibility.missing"
            ]
        );
        assert_eq!(several["items"][0]["text"], "12 Homebrew updates");
        assert_eq!(several["items"][1]["count"], 3);
        assert_eq!(several["items"][2]["count"], serde_json::Value::Null);

        attention.set(HOMEBREW, homebrew_items(Some(12), true, true));
        let failed = &listing(&attention)["items"][0];
        assert_eq!(
            (failed["id"].as_str(), failed["severity"].as_str()),
            (Some("homebrew.check_failed"), Some("error"))
        );
    }

    #[test]
    fn the_listing_stays_english_whatever_language_the_items_were_made_in() {
        let items = homebrew_items(Some(5), false, true);
        let german = text_in(&items[0], "de");
        assert_ne!(german, text_in(&items[0], "en"));
        assert_eq!(
            text_in(&items[0], "en"),
            items[0].text,
            "the UI text is the same item"
        );
        let item = Item {
            text: german,
            ..items[0].clone()
        };
        let mut attention = Attention::default();
        attention.set(HOMEBREW, vec![item]);
        assert_eq!(
            listing(&attention)["items"][0]["text"],
            "5 Homebrew updates"
        );
        for (id, count) in [
            ("clipboard.likely_passwords", Some(21)),
            ("accessibility.missing", None),
            ("homebrew.check_failed", None),
        ] {
            let item = Item {
                id,
                count,
                ..items[0].clone()
            };
            for language in toolcrab_ui::i18n::LANGUAGES {
                let text = text_in(&item, language.code);
                assert!(
                    !text.is_empty() && !text.starts_with("attention."),
                    "{id} {text}"
                );
            }
        }
    }

    fn item(source: &'static str, text: &str, severity: Severity) -> Item {
        Item {
            source,
            id: "test",
            count: None,
            file: None,
            severity,
            text: text.into(),
            target: Target::Tool(source),
        }
    }

    fn texts(attention: &Attention) -> Vec<&str> {
        attention.items().iter().map(|i| i.text.as_str()).collect()
    }

    #[test]
    fn sources_merge_in_the_order_they_first_gave_items() {
        let mut attention = Attention::default();
        assert_eq!((attention.count(), attention.worst()), (0, None));
        attention.set("a", vec![item("a", "a1", Severity::Warning)]);
        attention.set(
            "b",
            vec![
                item("b", "b1", Severity::Warning),
                item("b", "b2", Severity::Warning),
            ],
        );
        assert_eq!(texts(&attention), ["a1", "b1", "b2"]);
        assert_eq!(attention.count(), 3);
    }

    #[test]
    fn a_source_replaces_its_items_in_place() {
        let mut attention = Attention::default();
        attention.set("a", vec![item("a", "a1", Severity::Warning)]);
        attention.set("b", vec![item("b", "b1", Severity::Warning)]);
        attention.set("c", vec![item("c", "c1", Severity::Warning)]);
        attention.set(
            "b",
            vec![
                item("b", "b2", Severity::Error),
                item("b", "b3", Severity::Warning),
            ],
        );
        assert_eq!(
            texts(&attention),
            ["a1", "b2", "b3", "c1"],
            "b keeps its place"
        );
        attention.set("a", vec![item("a", "a2", Severity::Warning)]);
        assert_eq!(
            texts(&attention),
            ["a2", "b2", "b3", "c1"],
            "the first place"
        );
        attention.set("c", vec![item("c", "c2", Severity::Warning)]);
        assert_eq!(
            texts(&attention),
            ["a2", "b2", "b3", "c2"],
            "the last place"
        );
    }

    #[test]
    fn a_source_with_nothing_left_disappears_and_others_stay() {
        let mut attention = Attention::default();
        attention.set("a", vec![item("a", "a1", Severity::Error)]);
        attention.set("b", vec![item("b", "b1", Severity::Warning)]);
        assert_eq!(attention.worst(), Some(Severity::Error));
        attention.set("a", Vec::new());
        assert_eq!(texts(&attention), ["b1"]);
        assert_eq!(
            attention.worst(),
            Some(Severity::Warning),
            "the error went with it"
        );
        attention.set("never", Vec::new());
        attention.set("b", Vec::new());
        assert_eq!(attention, Attention::default());
    }

    #[test]
    fn a_source_cannot_set_the_items_of_another() {
        let mut attention = Attention::default();
        attention.set("b", vec![item("b", "b1", Severity::Warning)]);
        attention.set("a", vec![item("b", "forged", Severity::Error)]);
        assert_eq!(texts(&attention), ["b1"]);
    }

    #[test]
    fn homebrew_counts_updates_only_when_allowed_and_a_failure_wins() {
        let texts =
            |items: Vec<Item>| -> Vec<String> { items.into_iter().map(|i| i.text).collect() };
        assert!(homebrew_items(None, true, true).is_empty(), "feature off");
        assert!(homebrew_items(Some(0), false, true).is_empty());
        assert_eq!(
            texts(homebrew_items(Some(1), false, true)),
            ["1 Homebrew update"]
        );
        assert_eq!(
            texts(homebrew_items(Some(12), false, true)),
            ["12 Homebrew updates"]
        );
        assert!(
            homebrew_items(Some(12), false, false).is_empty(),
            "setting off"
        );
        let failed = homebrew_items(Some(3), true, false);
        assert_eq!(failed.len(), 1, "the error shows even with updates hidden");
        assert_eq!(failed[0].severity, Severity::Error);
        assert_eq!(failed[0].target, Target::Tool(HOMEBREW));
        assert_eq!(
            homebrew_items(Some(2), false, true)[0].severity,
            Severity::Warning
        );
        assert_eq!(failed[0].text, "The Homebrew check failed");
    }

    #[test]
    fn the_homebrew_count_takes_its_plural_form() {
        let text = |count| homebrew_items(Some(count), false, true)[0].text.clone();
        assert_eq!(text(1), "1 Homebrew update");
        assert_eq!(text(2), "2 Homebrew updates");
        assert_eq!(text(5), "5 Homebrew updates");
        assert_eq!(text(21), "21 Homebrew updates");
    }

    #[test]
    fn the_tooltip_counts_the_items() {
        assert_eq!(tooltip(0), "0 things need your attention");
        assert_eq!(tooltip(1), "1 thing needs your attention");
        assert_eq!(tooltip(2), "2 things need your attention");
        assert_eq!(tooltip(5), "5 things need your attention");
        assert_eq!(tooltip(21), "21 things need your attention");
    }

    #[test]
    fn accessibility_is_asked_for_only_when_missing_and_needed() {
        assert!(accessibility_items(true, true).is_empty());
        assert!(accessibility_items(true, false).is_empty());
        assert!(
            accessibility_items(false, false).is_empty(),
            "nothing needs it"
        );
        let items = accessibility_items(false, true);
        assert_eq!(items.len(), 1);
        assert_eq!(
            (items[0].severity, items[0].target),
            (Severity::Warning, Target::RequestAccessibility)
        );
        assert_eq!(
            items[0].text,
            "Accessibility permission is missing (paste and media keys)"
        );
    }

    #[test]
    fn the_clipboard_counts_likely_passwords_while_the_signal_is_on() {
        assert!(clipboard_items(0, true).is_empty(), "none left");
        assert!(clipboard_items(3, false).is_empty(), "signal off");
        assert!(clipboard_items(0, false).is_empty());
        let one = clipboard_items(1, true);
        assert_eq!(one.len(), 1);
        assert_eq!(
            (one[0].source, one[0].severity, one[0].target),
            (CLIPBOARD, Severity::Warning, Target::Tool(CLIPBOARD))
        );
        assert_eq!(one[0].text, "1 copy looks like a password");
        for count in [2, 5, 21] {
            assert_eq!(
                clipboard_items(count, true)[0].text,
                format!("{count} copies look like passwords")
            );
        }
        assert_eq!(
            CLIPBOARD,
            crate::popover::CLIPBOARD_SECTION,
            "opens the clipboard tool"
        );
    }

    #[test]
    fn the_clipboard_item_sits_beside_homebrew_and_clears_alone() {
        let mut attention = Attention::default();
        attention.set(HOMEBREW, homebrew_items(Some(2), false, true));
        attention.set(CLIPBOARD, clipboard_items(1, true));
        assert_eq!(attention.count(), 2, "both reasons at once");
        attention.set(CLIPBOARD, clipboard_items(0, true));
        assert_eq!(attention.count(), 1);
        assert_eq!(attention.items()[0].source, HOMEBREW);
    }

    #[test]
    fn a_broken_config_names_its_copy_until_it_is_seen() {
        assert!(
            config_items(None).is_empty(),
            "nothing broken, or already seen"
        );
        let copy = std::path::Path::new("/data/toolcrab/config.toml.broken.2");
        let items = config_items(Some(copy));
        assert_eq!(items.len(), 1);
        assert_eq!(
            (items[0].source, items[0].severity, items[0].target),
            (SETTINGS, Severity::Error, Target::RevealConfigCopy)
        );
        assert_eq!(
            items[0].text,
            "config.toml could not be read, so the defaults are in use; it was kept as config.toml.broken.2"
        );
        let mut attention = Attention::default();
        attention.set(HOMEBREW, homebrew_items(Some(2), false, true));
        attention.set(SETTINGS, items);
        let listed = &listing(&attention)["items"][1];
        assert_eq!(listed["id"], "settings.config_broken");
        assert_eq!(listed["severity"], "error");
        assert_eq!(listed["count"], serde_json::Value::Null);
        assert_eq!(
            listed["text"],
            attention.items()[1].text,
            "English, with the file name"
        );
        for language in toolcrab_ui::i18n::LANGUAGES {
            let text = text_in(&attention.items()[1], language.code);
            assert!(
                text.contains("config.toml.broken.2") && !text.contains("%{"),
                "{} {text}",
                language.code
            );
        }
        attention.set(SETTINGS, config_items(None));
        assert_eq!(attention.count(), 1, "seen: only Homebrew is left");
    }

    #[test]
    fn the_header_row_takes_room_only_while_there_are_items() {
        assert_eq!(header_height(0), 0.0);
        assert_eq!(header_height(1), ROW_HEIGHT + tokens::GAP);
        assert_eq!(header_height(9), header_height(1));
    }
}
