//! The settings pages of the main window's Settings mode: gpui-component's `Settings` with
//! one `SettingPage` per page. General, Island and Selection are declared here (`app_pages`;
//! Selection's groups and settings come from the clipboard feature), each
//! feature declares its own (`FeatureUi::settings_page`), About with the update is
//! `about_page`, and one renderer draws them all;
//! Modules and Agents are hand-written.

pub use agents_page::AgentsModel;

mod about_page;
pub(crate) mod agent_rows;
pub(crate) mod agents_page;
mod app_pages;
mod backdrop_rows;
mod modules_page;
#[cfg(test)]
mod tests;

use std::cell::Cell;
use std::rc::Rc;

use gpui::{App, Entity, Pixels, SharedString, div};
use gpui_component::Icon;
use gpui_component::setting::{SelectIndex, SettingPage, Settings};
use serde_json::Value;
use toolcrab_core::Settings as Config;
use toolcrab_core::setting::{Kind, SettingSpec};
use toolcrab_platform::Capabilities;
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
    pub const ABOUT: Self = Self(crate::update::view::PAGE);

    /// Every page, in sidebar order.
    pub fn all() -> Vec<SettingsPage> {
        pages(&crate::features::uis(), false)
            .iter()
            .map(|page| SettingsPage(page.id))
            .collect()
    }

    /// The pages the sidebar lists with `settings` where the session offers `capabilities`, in
    /// sidebar order: the only pages `window.open --page` offers.
    pub fn listed(settings: &Config, capabilities: &Capabilities) -> Vec<SettingsPage> {
        listed(&crate::features::uis(), false, settings, capabilities)
            .iter()
            .map(|page| SettingsPage(page.id))
            .collect()
    }

    pub fn id(self) -> &'static str {
        self.0
    }

    /// Position among the `listed` pages; the first when it is not listed.
    fn index(self, listed: &[Page]) -> usize {
        listed
            .iter()
            .position(|page| page.id == self.0)
            .unwrap_or(0)
    }

    /// Its icon in the sidebar.
    #[cfg(test)]
    pub(crate) fn lucide(self) -> Lucide {
        pages(&crate::features::uis(), false)
            .iter()
            .find(|page| page.id == self.0)
            .map_or(Lucide::Settings, |page| page.icon)
    }

    /// The page's name in the sidebar, in the user's language.
    #[cfg(test)]
    pub fn label(self) -> String {
        pages(&crate::features::uis(), false)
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

/// Every page in sidebar order: General, Modules, Agents, then the Island and Selection pages
/// and the features' pages by rank, and About last. `read_aloud_ready`: whether Read aloud's
/// selection action is ready, for the Selection page; known only with a running app, so what is
/// decided without one passes false.
fn pages(uis: &UiRegistry, read_aloud_ready: bool) -> Vec<Page> {
    let mut ranked: Vec<PageSpec> = uis.pages();
    ranked.push(app_pages::island_page());
    ranked.push(app_pages::selection_page(read_aloud_ready));
    ranked.sort_by_key(|page| page.rank);
    let mut pages = vec![
        Page::declared(app_pages::general_page(
            toolcrab_ui::i18n::words().tray_icon_settings,
        )),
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
    // Tests draw the page of an install that updates itself, so the golden files agree on
    // every system and build.
    let reach = if cfg!(test) {
        crate::update::Reach::InPlace
    } else {
        crate::update::reach()
    };
    pages.push(Page::declared(about_page::about_page(reach)));
    pages
}

/// The pages the sidebar lists with `settings` where the session offers `capabilities`: not a
/// page that needs what the session lacks (`section_needs`), nor one left with nothing to show.
fn listed(
    uis: &UiRegistry,
    read_aloud_ready: bool,
    settings: &Config,
    capabilities: &Capabilities,
) -> Vec<Page> {
    pages(uis, read_aloud_ready)
        .into_iter()
        .filter(|page| {
            capabilities.offers(section_needs(page.id))
                && match &page.body {
                    Body::Declared(spec) => !spec.offered(settings, capabilities).is_empty(),
                    Body::Modules => crate::features::needs_by_feature()
                        .iter()
                        .any(|(_, needs)| capabilities.offers(*needs)),
                    Body::Agents => true,
                }
        })
        .collect()
}

/// For a registry setting, the capability it needs that `capabilities` lacks; `None`: the
/// setting is offered (`settings.list` lists it, `get` and `set` take it). A setting a Settings
/// row edits (`Row::setting`, an Agents switch) is offered while one such row would be listed
/// (its page's need and its own); any other (a `features.<id>` switch, a row shown only while
/// another setting is on) while the feature it belongs to is.
pub fn setting_lacks(
    capabilities: &Capabilities,
) -> impl Fn(&SettingSpec) -> Option<toolcrab_platform::Capability> + use<> {
    let capabilities = *capabilities;
    let rows = edited_settings(&crate::features::uis());
    move |spec| {
        let lacking = |needs: &[Option<toolcrab_platform::Capability>]| {
            needs
                .iter()
                .flatten()
                .copied()
                .find(|capability| !capabilities.offers(Some(*capability)))
        };
        let name = spec.name();
        let mut edited = rows
            .iter()
            .filter(|(setting, _)| *setting == name)
            .peekable();
        if edited.peek().is_some() {
            let mut first = None;
            for (_, needs) in edited {
                match lacking(needs) {
                    None => return None,
                    Some(capability) => first = first.or(Some(capability)),
                }
            }
            return first;
        }
        let feature = if spec.section == "features" {
            spec.key
        } else {
            spec.section
        };
        lacking(&[section_needs(feature)])
    }
}

/// What the settings of `section` (a feature id or one of the app's sections) and the page of
/// that id need: their feature's; `[selection]`, whose page no feature declares, needs
/// selections to read.
pub(crate) fn section_needs(section: &str) -> Option<toolcrab_platform::Capability> {
    if section == toolcrab_clipboard::SELECTION {
        return Some(toolcrab_platform::Capability::SelectionCopy);
    }
    crate::features::needs(section)
}

/// Each registry setting a row of the Settings window edits, with what listing that row needs
/// (its page's need and its own), the pages built with the default settings.
fn edited_settings(uis: &UiRegistry) -> Vec<(String, [Option<toolcrab_platform::Capability>; 2])> {
    let settings = Config::default();
    pages(uis, false)
        .into_iter()
        .flat_map(|page| {
            let page_needs = section_needs(page.id);
            match page.body {
                Body::Declared(spec) => (spec.groups)(&settings, &Capabilities::ALL)
                    .into_iter()
                    .flat_map(|group| group.rows)
                    .filter_map(|row| Some((row.setting()?.to_string(), [page_needs, row.needs])))
                    .collect(),
                Body::Agents => agents_page::agent_switches()
                    .iter()
                    .map(|spec| (spec.name(), [page_needs, agents_page::switch_needs(spec)]))
                    .collect(),
                Body::Modules => Vec::new(),
            }
        })
        .collect()
}

/// What the sidebar lists with `settings` and `capabilities`, without a window: each listed
/// page with what it needs and its items (declared rows, modules, agent switches) with theirs.
#[cfg(test)]
pub(crate) fn outline(settings: &Config, capabilities: &Capabilities) -> Vec<OutlinePage> {
    listed(&crate::features::uis(), false, settings, capabilities)
        .into_iter()
        .map(|page| OutlinePage {
            id: page.id,
            needs: section_needs(page.id),
            items: match &page.body {
                Body::Declared(spec) => spec
                    .offered(settings, capabilities)
                    .iter()
                    .flat_map(|group| &group.rows)
                    .map(|row| (row.describe().to_string(), row.needs))
                    .collect(),
                Body::Modules => modules_page::listed(
                    crate::all_features()
                        .features
                        .iter()
                        .map(|feature| toolcrab_core::FeatureInfo::of(feature.as_ref(), false))
                        .collect(),
                    capabilities,
                )
                .into_iter()
                .map(|feature| (format!("module {}", feature.id), feature.needs))
                .collect(),
                Body::Agents => agents_page::offered_switches(capabilities)
                    .iter()
                    .map(|spec| {
                        (
                            format!("agent switch {}", spec.name()),
                            agents_page::switch_needs(spec),
                        )
                    })
                    .collect(),
            },
        })
        .collect()
}

/// One page of `outline`.
#[cfg(test)]
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct OutlinePage {
    pub id: &'static str,
    pub needs: Option<toolcrab_platform::Capability>,
    pub items: Vec<(String, Option<toolcrab_platform::Capability>)>,
}

/// The declared pages (all but Modules and Agents), in sidebar order.
#[cfg(test)]
pub(crate) fn declared_pages() -> Vec<PageSpec> {
    pages(&crate::features::uis(), false)
        .into_iter()
        .filter_map(|page| match page.body {
            Body::Declared(spec) => Some(spec),
            Body::Modules | Body::Agents => None,
        })
        .collect()
}

/// The settings page of feature `id` (the Agents tab's is the Agents page); `None` for a
/// feature without one.
pub fn page_for_feature(id: &str) -> Option<SettingsPage> {
    if id == crate::agent_hub::ID {
        return Some(SettingsPage::AGENTS);
    }
    let app = [
        SettingsPage::GENERAL,
        SettingsPage::MODULES,
        SettingsPage::AGENTS,
        SettingsPage::ABOUT,
    ];
    SettingsPage::all()
        .into_iter()
        .find(|page| page.0 == id && !app.contains(page))
}

/// Every settings page, opening on `page`, for a page area `content_width` wide (the element's
/// width minus its sidebar). gpui-component keeps the selected page in state keyed by `id`, so a
/// new `id` is how a shown element jumps to another page. The page on show is written to `shown`
/// whenever it is drawn, as the element tells nobody about a click. `agents` is what the Agents
/// page knows of the agents.
pub fn settings(
    id: impl Into<SharedString>,
    page: SettingsPage,
    shown: Rc<Cell<SettingsPage>>,
    content_width: Pixels,
    agents: &Entity<AgentsModel>,
    cx: &App,
) -> Settings {
    let layout = row_layout(content_width);
    let uis = cx.global::<UiRegistry>();
    let now = settings::get(cx);
    let capabilities = toolcrab_platform::capabilities();
    let read_aloud_ready =
        crate::pill::ready_action(toolcrab_clipboard::QuickAction::ReadAloud, cx).is_some();
    let listed = listed(uis, read_aloud_ready, now, &capabilities);
    Settings::new(id.into())
        .default_selected_index(SelectIndex {
            page_ix: page.index(&listed),
            group_ix: None,
        })
        .pages(listed.into_iter().map(|which| {
            let shown = shown.clone();
            let page = SettingsPage(which.id);
            let built: SettingPage = match which.body {
                Body::Declared(spec) => spec.render(layout, now, &capabilities),
                Body::Modules => modules_page::modules_page(t!(which.label_key), &capabilities, cx),
                Body::Agents => {
                    agents_page::agents_page(t!(which.label_key), &capabilities, agents, cx)
                }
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
/// apply at once. The controls offer only values that pass; a refusal is logged by its code, as
/// its message may quote the value.
pub fn store(name: &str, value: Value, cx: &mut App) {
    if let Err(error) = crate::settings_commands::change_by_user(name, value, cx) {
        log::warn!("`{name}` not stored: {:?}", error.code);
    }
}

/// Registry setting `name`, whatever this Mac's features.
fn registry_spec(name: &str) -> SettingSpec {
    crate::settings_commands::all(&[])
        .into_iter()
        .find(|spec| spec.name() == name)
        .unwrap_or_else(|| panic!("`{name}` is a registry setting"))
}

/// `list` with only the words list setting `name` knows, each once: a word from another
/// version would make the registry refuse the whole list, and this version never shows it.
pub(crate) fn known_words(name: &str, list: Vec<String>) -> Vec<String> {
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
