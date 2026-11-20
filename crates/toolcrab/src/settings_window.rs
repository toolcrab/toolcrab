//! The settings pages of the main window's Settings mode: gpui-component's `Settings` with
//! one `SettingPage` per page. General and Island are declared here (`app_pages`), each
//! feature declares its own (`FeatureUi::settings_page`), and one renderer draws them all;
//! Modules and Agents are hand-written.

mod agents_page;
mod app_pages;
mod modules_page;
#[cfg(test)]
mod tests;

use std::cell::Cell;
use std::rc::Rc;

use gpui::{App, Pixels, SharedString, div};
use gpui_component::Icon;
use gpui_component::setting::{SelectIndex, SettingPage, Settings};
use serde_json::Value;
use toolcrab_core::setting::{Kind, SettingSpec};
use toolcrab_ui::feature::UiRegistry;
use toolcrab_ui::settings_page::{PageSpec, row_layout};
use toolcrab_ui::{Lucide, key, t};

use crate::settings;

/// A settings page, by its word for commands (`window.open --page island`): a feature's page
/// uses the feature id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingsPage(pub &'static str);

impl SettingsPage {
    pub const GENERAL: Self = Self("general");
    pub const MODULES: Self = Self("modules");
    pub const AGENTS: Self = Self("agents");
    pub const ISLAND: Self = Self(toolcrab_island::ID);

    /// Every page, in sidebar order.
    pub fn all() -> Vec<SettingsPage> {
        pages(&crate::features::uis())
            .iter()
            .map(|page| SettingsPage(page.id))
            .collect()
    }

    pub fn id(self) -> &'static str {
        self.0
    }

    /// Position in the sidebar.
    fn index(self, uis: &UiRegistry) -> usize {
        pages(uis)
            .iter()
            .position(|page| page.id == self.0)
            .unwrap_or(0)
    }

    /// Its icon in the sidebar.
    #[cfg(test)]
    pub(crate) fn lucide(self) -> Lucide {
        pages(&crate::features::uis())
            .iter()
            .find(|page| page.id == self.0)
            .map_or(Lucide::Settings, |page| page.icon)
    }

    /// The page's name in the sidebar, in the user's language.
    #[cfg(test)]
    pub fn label(self) -> String {
        pages(&crate::features::uis())
            .iter()
            .find(|page| page.id == self.0)
            .map_or_else(String::new, |page| t!(page.label_key))
    }
}

/// What a page is made of.
enum Body {
    Declared(PageSpec),
    Modules,
    Agents,
}

/// One page of the sidebar.
struct Page {
    id: &'static str,
    label_key: &'static str,
    icon: Lucide,
    body: Body,
}

impl Page {
    fn declared(spec: PageSpec) -> Self {
        Self {
            id: spec.id,
            label_key: spec.label_key,
            icon: spec.icon,
            body: Body::Declared(spec),
        }
    }
}

/// Every page in sidebar order: General, Modules, Agents, then the Island page and the
/// features' pages by rank.
fn pages(uis: &UiRegistry) -> Vec<Page> {
    let mut ranked: Vec<PageSpec> = uis.pages();
    ranked.push(app_pages::island_page());
    ranked.sort_by_key(|page| page.rank);
    let mut pages = vec![
        Page::declared(app_pages::general_page()),
        Page {
            id: SettingsPage::MODULES.0,
            label_key: key!("settings.pages.modules"),
            icon: Lucide::LayoutDashboard,
            body: Body::Modules,
        },
        Page {
            id: SettingsPage::AGENTS.0,
            label_key: key!("settings.pages.agents"),
            icon: Lucide::Bot,
            body: Body::Agents,
        },
    ];
    pages.extend(ranked.into_iter().map(Page::declared));
    pages
}

/// The declared pages (all but Modules and Agents), in sidebar order.
#[cfg(test)]
pub(crate) fn declared_pages() -> Vec<PageSpec> {
    pages(&crate::features::uis())
        .into_iter()
        .filter_map(|page| match page.body {
            Body::Declared(spec) => Some(spec),
            Body::Modules | Body::Agents => None,
        })
        .collect()
}

/// The settings page of feature `id`; `None` for a feature without one.
pub fn page_for_feature(id: &str) -> Option<SettingsPage> {
    let app = [
        SettingsPage::GENERAL,
        SettingsPage::MODULES,
        SettingsPage::AGENTS,
    ];
    SettingsPage::all()
        .into_iter()
        .find(|page| page.0 == id && !app.contains(page))
}

/// Every settings page, opening on `page`, for a page area `content_width` wide (the element's
/// width minus its sidebar). gpui-component keeps the selected page in state keyed by `id`, so a
/// new `id` is how a shown element jumps to another page. The page on show is written to `shown`
/// whenever it is drawn, as the element tells nobody about a click.
pub fn settings(
    id: impl Into<SharedString>,
    page: SettingsPage,
    shown: Rc<Cell<SettingsPage>>,
    content_width: Pixels,
    cx: &App,
) -> Settings {
    let layout = row_layout(content_width);
    let uis = cx.global::<UiRegistry>();
    let now = settings::get(cx);
    Settings::new(id.into())
        .default_selected_index(SelectIndex {
            page_ix: page.index(uis),
            group_ix: None,
        })
        .pages(pages(uis).into_iter().map(|which| {
            let shown = shown.clone();
            let page = SettingsPage(which.id);
            let built: SettingPage = match which.body {
                Body::Declared(spec) => spec.render(layout, now),
                Body::Modules => modules_page::modules_page(t!(which.label_key), cx),
                Body::Agents => agents_page::agents_page(t!(which.label_key), cx),
            };
            built
                .icon(Icon::from(which.icon))
                .title_suffix(move |_, _| {
                    shown.set(page);
                    div()
                })
        }))
}

/// Stores `value` for registry setting `name` the way `settings.set` does: check, store and
/// apply at once. The controls offer only values that pass; a refusal is logged.
pub fn store(name: &str, value: Value, cx: &mut App) {
    if let Err(error) = crate::settings_commands::change_by_user(name, value, cx) {
        eprintln!("toolcrab: {}", error.message);
    }
}

/// Registry setting `name`, whatever this Mac's features.
fn registry_spec(name: &str) -> SettingSpec {
    crate::settings_commands::all(&[], false)
        .into_iter()
        .find(|spec| spec.name() == name)
        .unwrap_or_else(|| panic!("`{name}` is a registry setting"))
}

/// `list` with only the words list setting `name` knows, each once: a word from another
/// version would make the registry refuse the whole list, and this version never shows it.
fn known_words(name: &str, list: Vec<String>) -> Vec<String> {
    let Kind::List {
        members: Some(members),
    } = registry_spec(name).kind
    else {
        return list;
    };
    let mut known: Vec<String> = Vec::new();
    for word in list {
        if members.contains(&word.as_str()) && !known.contains(&word) {
            known.push(word);
        }
    }
    known
}
