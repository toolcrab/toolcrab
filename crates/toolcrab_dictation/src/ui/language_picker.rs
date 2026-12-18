//! The languages row of the settings page: a one-line summary of the chosen languages that
//! opens a filterable list of all offered ones, the weaker ones last and marked, their warning
//! under the list.
//! Each click checks or unchecks one language and the list stays open; the last one stays.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext, Context, Entity, IntoElement, ParentElement, SharedString, Styled,
    Subscription, Task, Window, div, px,
};
use gpui_component::combobox::{Caret, Combobox, ComboboxEvent, ComboboxState};
use gpui_component::searchable_list::{
    SearchableListChange, SearchableListDelegate, SearchableListItem,
};
use gpui_component::setting::RenderOptions;
use gpui_component::{ActiveTheme, Icon, IconName, IndexPath, Sizable, StyledExt, h_flex, v_flex};
use serde_json::json;
use toolcrab_speech::languages::{LANGUAGES, Tier};
use toolcrab_ui::settings_page::FIELD_MAX_W;
use toolcrab_ui::{host, key, t};

use super::contract::dictation_settings;
use crate::DictationSettings;
use toolcrab_ui::i18n::speech_language_name;

/// Characters the names of the summary may take; the languages past them are counted.
const SUMMARY_CHARS: usize = 20;
/// Names the summary shows at most.
const SUMMARY_NAMES: usize = 3;

/// The chosen languages in one short line: the first names that fit `SUMMARY_CHARS` (at least
/// one, at most `SUMMARY_NAMES`), then "+N" for the rest; empty for none.
pub fn summary(names: &[&str]) -> String {
    let mut used = 0;
    let mut shown = 0;
    for name in names {
        let width = name.chars().count() + if shown > 0 { 2 } else { 0 };
        if shown > 0 && (shown == SUMMARY_NAMES || used + width > SUMMARY_CHARS) {
            break;
        }
        used += width;
        shown += 1;
    }
    let text = names[..shown].join(", ");
    match names.len() - shown {
        0 => text,
        rest => format!(
            "{text} {}",
            t!(
                "settings.dictation.languages_more",
                count = toolcrab_ui::i18n::count(rest as u64)
            )
        ),
    }
}

/// The languages to store after the list's selection became `values`: the `applied` ones still
/// chosen in their order, then the new ones in the order they were checked; `applied` itself
/// when `values` is empty.
pub fn chosen(applied: &[String], values: &[&str]) -> Vec<String> {
    if values.is_empty() {
        return applied.to_vec();
    }
    let kept = applied
        .iter()
        .filter(|code| values.contains(&code.as_str()));
    let added = values
        .iter()
        .filter(|code| !applied.iter().any(|known| known == *code))
        .map(|code| code.to_string());
    kept.cloned().chain(added).collect()
}

/// The languages to store after `code` is added: the `applied` ones, then `code` unless it is
/// among them.
pub fn with_language(applied: &[String], code: &str) -> Vec<String> {
    let mut values: Vec<&str> = applied.iter().map(String::as_str).collect();
    values.push(code);
    chosen(applied, &values)
}

/// Adds `code` after the chosen languages, as a check in the list does.
pub fn add_language(code: &str, cx: &mut App) {
    let applied = applied_codes(&dictation_settings(cx));
    store(&applied, with_language(&applied, code), cx);
}

fn store(applied: &[String], next: Vec<String>, cx: &mut App) {
    if next != applied {
        host::store("dictation.languages", json!(next), cx);
    }
}

/// The codes the list offers: the main languages, then the weaker ones, in the catalog's order.
pub fn offered() -> [Vec<&'static str>; 2] {
    let tier = |wanted: Tier| {
        LANGUAGES
            .iter()
            .filter(|language| language.tier == wanted)
            .map(|language| language.code)
            .collect()
    };
    [tier(Tier::Main), tier(Tier::Weaker)]
}

pub fn applied_codes(settings: &DictationSettings) -> Vec<String> {
    settings
        .languages()
        .into_iter()
        .map(|code| code.0)
        .collect()
}

#[derive(Clone)]
pub struct Language {
    code: &'static str,
    name: SharedString,
    /// One of the weaker languages: the row carries the warning mark.
    weak: bool,
}

impl SearchableListItem for Language {
    type Value = &'static str;

    fn title(&self) -> SharedString {
        self.name.clone()
    }

    fn value(&self) -> &Self::Value {
        &self.code
    }

    fn matches(&self, query: &str) -> bool {
        let query = query.trim().to_lowercase();
        self.name.to_lowercase().contains(&query) || self.code.starts_with(&query)
    }

    fn render(&self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        h_flex()
            .gap_1()
            .items_center()
            .child(div().min_w_0().truncate().child(self.name.clone()))
            .when(self.weak, |row| row.child(weak_mark(cx)))
    }
}

/// The mark of a weaker language, in its row and beside the warning under the list.
fn weak_mark(cx: &App) -> Icon {
    Icon::new(IconName::TriangleAlert)
        .xsmall()
        .text_color(cx.theme().warning)
}

/// The warning under the list: the virtual list gives every group heading one height, so a
/// heading taller than one line would overlap the rows.
fn weak_warning(cx: &App) -> AnyElement {
    h_flex()
        .p_1()
        .gap_2()
        .items_start()
        .child(div().pt_0p5().child(weak_mark(cx)))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(
                    div()
                        .text_sm()
                        .font_medium()
                        .child(t!(key!("settings.dictation.weaker_languages"))),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(t!(key!("settings.dictation.weaker_warning"))),
                ),
        )
        .into_any_element()
}

/// The two groups of `offered` and, per group with a match, its matching rows.
pub struct Languages {
    groups: [Vec<Language>; 2],
    matched: Vec<(usize, Vec<usize>)>,
}

impl Languages {
    fn new() -> Self {
        let [main, weaker] = offered().map(|codes| {
            codes
                .into_iter()
                .map(|code| Language {
                    code,
                    name: speech_language_name(code).to_string().into(),
                    weak: false,
                })
                .collect::<Vec<_>>()
        });
        let weaker = weaker
            .into_iter()
            .map(|language| Language {
                weak: true,
                ..language
            })
            .collect();
        let groups = [main, weaker];
        let matched = groups
            .iter()
            .enumerate()
            .map(|(group, items)| (group, (0..items.len()).collect()))
            .collect();
        Self { groups, matched }
    }
}

impl SearchableListDelegate for Languages {
    type Item = Language;

    fn sections_count(&self, _: &App) -> usize {
        self.matched.len()
    }

    fn items_count(&self, section: usize) -> usize {
        self.matched.get(section).map_or(0, |(_, rows)| rows.len())
    }

    fn item(&self, ix: IndexPath) -> Option<&Language> {
        let (group, rows) = self.matched.get(ix.section)?;
        self.groups[*group].get(*rows.get(ix.row)?)
    }

    fn position<V>(&self, value: &V) -> Option<IndexPath>
    where
        Language: SearchableListItem<Value = V>,
        V: PartialEq,
    {
        self.matched
            .iter()
            .enumerate()
            .find_map(|(section, (group, rows))| {
                let row = rows
                    .iter()
                    .position(|row| self.groups[*group][*row].value() == value)?;
                Some(IndexPath::default().section(section).row(row))
            })
    }

    fn perform_search(&mut self, query: &str, _: &mut Window, _: &mut App) -> Task<()> {
        self.matched = self
            .groups
            .iter()
            .enumerate()
            .filter_map(|(group, items)| {
                let rows: Vec<usize> = (0..items.len())
                    .filter(|row| items[*row].matches(query))
                    .collect();
                (!rows.is_empty()).then_some((group, rows))
            })
            .collect();
        Task::ready(())
    }

    /// Applies the toggle unless it would leave no language chosen.
    fn on_will_change(
        &mut self,
        selection: &mut Vec<(IndexPath, Language)>,
        changes: &[SearchableListChange],
    ) {
        let before = selection.clone();
        for change in changes {
            match *change {
                SearchableListChange::Select { index } => {
                    if let Some(item) = self.item(index).cloned()
                        && !selection.iter().any(|(_, known)| known.code == item.code)
                    {
                        selection.push((index, item));
                    }
                }
                SearchableListChange::Deselect { index } => {
                    if let Some(item) = self.item(index) {
                        selection.retain(|(_, known)| known.code != item.code);
                    }
                }
            }
        }
        if selection.is_empty() {
            *selection = before;
        }
    }
}

/// The offered code equal to `code`.
pub(super) fn static_code(code: &str) -> Option<&'static str> {
    LANGUAGES
        .iter()
        .map(|language| language.code)
        .find(|known| *known == code)
}

struct Picker {
    list: Entity<ComboboxState<Languages>>,
    _change: Subscription,
}

impl Picker {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let list = cx.new(|cx| {
            ComboboxState::new(Languages::new(), Vec::new(), window, cx)
                .multiple(true)
                .searchable(true)
        });
        let change = cx.subscribe(&list, |_, _, event: &ComboboxEvent<Languages>, cx| {
            if let ComboboxEvent::Change(values) = event {
                let applied = applied_codes(&dictation_settings(cx));
                store(&applied, chosen(&applied, values), cx);
            }
        });
        Self {
            list,
            _change: change,
        }
    }
}

/// The row's control; it follows a change of the setting made elsewhere.
pub fn render(options: &RenderOptions, window: &mut Window, cx: &mut App) -> AnyElement {
    let picker = window.use_keyed_state("dictation-languages", cx, Picker::new);
    let list = picker.read(cx).list.clone();
    let applied: Vec<&'static str> = applied_codes(&dictation_settings(cx))
        .iter()
        .filter_map(|code| static_code(code))
        .collect();
    let mut shown = list.read(cx).selected_values();
    shown.sort_unstable();
    let mut wanted = applied.clone();
    wanted.sort_unstable();
    if shown != wanted {
        list.update(cx, |list, cx| {
            list.set_selected_values(&applied, window, cx)
        });
    }
    let combobox = Combobox::new(&list)
        .with_size(options.size())
        .disabled(options.is_disabled())
        .search_placeholder(t!("settings.dictation.languages_filter"))
        .menu_width(px(280.))
        .menu_max_h(px(360.))
        .footer(|_, cx| weak_warning(cx))
        .w_full()
        .render_trigger(|trigger, _, cx| {
            let names: Vec<&str> = trigger
                .selection()
                .iter()
                .map(|(_, language)| speech_language_name(language.code))
                .collect();
            h_flex()
                .w_full()
                .gap_1()
                .items_center()
                .child(div().flex_1().min_w_0().truncate().child(summary(&names)))
                .child(Caret::new(trigger.size()).text_color(cx.theme().muted_foreground))
        });
    let field = div().child(combobox);
    match options.layout() {
        gpui::Axis::Horizontal => field.w(FIELD_MAX_W),
        gpui::Axis::Vertical => field.w_full(),
    }
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn codes(list: &[&str]) -> Vec<String> {
        list.iter().map(|code| code.to_string()).collect()
    }

    #[test]
    fn the_summary_shows_the_first_names_that_fit_and_counts_the_rest() {
        assert_eq!(summary(&[]), "", "none");
        assert_eq!(summary(&["English"]), "English");
        assert_eq!(summary(&["English", "Deutsch"]), "English, Deutsch");
        assert_eq!(
            summary(&["uk", "ru", "en"]),
            "uk, ru, en",
            "three short ones"
        );
        assert_eq!(
            summary(&["English", "Deutsch", "Polski"]),
            "English, Deutsch +1",
            "the third would pass the room"
        );
        assert_eq!(
            summary(&["uk", "ru", "en", "de"]),
            "uk, ru, en +1",
            "never more than three names"
        );
        assert_eq!(
            summary(&["English", "Deutsch", "Polski", "Suomi"]),
            "English, Deutsch +2"
        );
    }

    #[test]
    fn a_long_first_name_is_shown_and_a_long_second_one_counted() {
        assert_eq!(summary(&["Bahasa Indonesia"]), "Bahasa Indonesia");
        assert_eq!(
            summary(&["Bahasa Indonesia", "Bahasa Melayu"]),
            "Bahasa Indonesia +1"
        );
        let long = "A name far longer than the whole room";
        assert_eq!(summary(&[long, "English"]), format!("{long} +1"));
        assert_eq!(
            summary(&["Українська", "Русский"]),
            "Українська, Русский",
            "characters, not bytes"
        );
    }

    #[test]
    fn the_summary_of_every_language_fits_one_short_line() {
        let all: Vec<&str> = offered()
            .concat()
            .into_iter()
            .map(speech_language_name)
            .collect();
        assert_eq!(all.len(), 44);
        let text = summary(&all);
        assert_eq!(text, "Español, Italiano +42");
        assert!(text.chars().count() <= SUMMARY_CHARS + " +44".len());
    }

    #[test]
    fn the_list_offers_the_32_main_languages_then_the_12_weaker_ones() {
        let [main, weaker] = offered();
        assert_eq!((main.len(), weaker.len()), (32, 12));
        let languages = Languages::new();
        assert_eq!(languages.matched.len(), 2);
        assert_eq!(languages.items_count(0), 32);
        assert_eq!(languages.items_count(1), 12);
        assert!(main.contains(&"uk") && weaker.contains(&"he"));
        let position = languages.position(&"he");
        assert_eq!(position, Some(IndexPath::default().section(1).row(11)));
    }

    #[test]
    fn only_the_weaker_languages_carry_the_mark() {
        let languages = Languages::new();
        let weak = |section, rows: usize| -> Vec<bool> {
            (0..rows)
                .map(|row| {
                    let index = IndexPath::default().section(section).row(row);
                    languages.item(index).unwrap().weak
                })
                .collect()
        };
        assert!(weak(0, 32).iter().all(|weak| !weak), "no main language");
        assert!(weak(1, 12).iter().all(|weak| *weak), "every weaker one");
        let first = IndexPath::default().section(1);
        let last = IndexPath::default().section(1).row(11);
        assert!(languages.item(first).unwrap().weak && languages.item(last).unwrap().weak);
        assert!(!languages.item(IndexPath::default().row(31)).unwrap().weak);
    }

    #[test]
    fn a_language_is_found_by_its_name_or_code() {
        let ukrainian = Language {
            code: "uk",
            name: "Українська".into(),
            weak: false,
        };
        assert!(ukrainian.matches("укр"));
        assert!(ukrainian.matches("УКР"), "any case");
        assert!(ukrainian.matches("uk"));
        assert!(ukrainian.matches(" uk "), "spaces around");
        assert!(ukrainian.matches(""), "no filter");
        assert!(!ukrainian.matches("k"), "the code matches from its start");
        assert!(!ukrainian.matches("english"));
    }

    #[test]
    fn a_toggle_that_would_leave_no_language_is_refused() {
        let mut languages = Languages::new();
        let uk = languages.position(&"uk").unwrap();
        let en = languages.position(&"en").unwrap();
        let uk_item = languages.item(uk).cloned().unwrap();
        let mut selection = vec![(uk, uk_item)];
        languages.on_will_change(
            &mut selection,
            &[SearchableListChange::Select { index: en }],
        );
        assert_eq!(selection.len(), 2, "added");
        languages.on_will_change(
            &mut selection,
            &[SearchableListChange::Deselect { index: uk }],
        );
        assert_eq!(
            selection.iter().map(|(_, l)| l.code).collect::<Vec<_>>(),
            ["en"]
        );
        languages.on_will_change(
            &mut selection,
            &[SearchableListChange::Deselect { index: en }],
        );
        assert_eq!(
            selection.iter().map(|(_, l)| l.code).collect::<Vec<_>>(),
            ["en"],
            "the last stays"
        );
    }

    #[test]
    fn the_stored_list_keeps_the_applied_order_and_appends_new_ones() {
        let applied = codes(&["uk", "ru"]);
        assert_eq!(
            chosen(&applied, &["uk", "ru", "en"]),
            codes(&["uk", "ru", "en"])
        );
        assert_eq!(
            chosen(&applied, &["ru", "uk"]),
            applied,
            "order of the list ignored"
        );
        assert_eq!(chosen(&applied, &["ru"]), codes(&["ru"]));
        assert_eq!(
            chosen(&applied, &["en", "ru", "de"]),
            codes(&["ru", "en", "de"])
        );
        assert_eq!(chosen(&applied, &[]), applied, "never none");
    }

    #[test]
    fn an_added_language_comes_once_after_the_chosen_ones() {
        assert_eq!(with_language(&codes(&["en"]), "uk"), codes(&["en", "uk"]));
        assert_eq!(
            with_language(&codes(&["de", "en", "fr"]), "uk"),
            codes(&["de", "en", "fr", "uk"]),
            "the others kept in their order"
        );
        let applied = codes(&["en", "uk"]);
        assert_eq!(with_language(&applied, "uk"), applied, "chosen already");
        assert_eq!(with_language(&applied, "en"), applied, "the first one too");
        assert_eq!(
            with_language(&[], "uk"),
            codes(&["uk"]),
            "nothing applied yet"
        );
    }
}
