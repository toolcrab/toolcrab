//! The UI side of a feature ([`FeatureUi`]): what it shows in the popover, the island and the
//! main window, its quick items and widgets, its actions on a selected text, its attention items
//! and its settings page. Each feature crate implements it next to its [`toolcrab_core::Feature`];
//! the app keeps them in a [`UiRegistry`] and names no feature itself. Declarations (ids, keys,
//! ranks) are plain data; the builders run with a `cx` once [`FeatureUi::install`] made the
//! feature's models.

use std::rc::Rc;

use gpui::{AnyView, App, Global, SharedString, Subscription, Window};
use toolcrab_core::Command;
use toolcrab_core::setting::SettingSpec;

use crate::attention::Item;
use crate::settings_page::PageSpec;
use crate::{
    CloseSection, DebugLog, Lucide, Presentation, QuickItem, QuickShape, Section, ShowSection,
    host, t,
};

/// A feature's section: its tab in the popover and the island, its tool in the main window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SectionSpec {
    /// The key of its title ([`key!`](crate::key)).
    pub title_key: &'static str,
    /// The icon of its built [`Section`].
    pub icon: Lucide,
    /// Whether it shows clipboard content (windows that draw it may hide from screen capture).
    pub shows_clipboard: bool,
}

/// Where a section is built and how it closes its window.
#[derive(Clone)]
pub struct SectionContext {
    pub presentation: Presentation,
    pub close: CloseSection,
    /// Given only while the window's debug output is on.
    pub debug: Option<DebugLog>,
}

/// A quick item the user can choose for a strip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuickSpec {
    /// Stable id in `[popover] quick` and `[island] quick`, `<feature>.<what>`.
    pub id: &'static str,
    /// The key of its title ([`key!`](crate::key)).
    pub title_key: &'static str,
    /// Its place in the Settings list and in a strip without a saved list (lower first).
    pub rank: u32,
    /// Shown when the config does not say.
    pub default: bool,
    /// The commands that do what the item does, so an agent can too.
    pub actions: &'static [&'static str],
    /// A capability it needs besides its feature's (`None`: only that one).
    pub needs: Option<toolcrab_platform::Capability>,
    /// Only shows by itself ([`FeatureUi::automatic_quick`]): never offered for choosing, and a
    /// saved list that names it is ignored.
    pub automatic_only: bool,
}

/// A quick item that shows by itself now, unless the island's widget panel shows `widget`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Automatic {
    pub id: &'static str,
    pub widget: Option<&'static str>,
}

/// A widget of the island's panel and of Home.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WidgetSpec {
    /// Its id in the config and in commands.
    pub name: &'static str,
    /// Its English title, for the commands' answers (`widgets.list`).
    pub title: &'static str,
    /// The key of its title in the "+" menu and the tooltips.
    pub title_key: &'static str,
    /// Its place in the "+" menu (lower first).
    pub rank: u32,
    /// On Home when `[window] home_widgets` is absent.
    pub home_default: bool,
    /// A capability it needs besides its feature's (`None`: only that one).
    pub needs: Option<toolcrab_platform::Capability>,
}

/// Something the user can do with one click, listed by name ([`FeatureUi::actions`]). Compiled-in
/// declarations only: never built from config text or an agent's input.
#[derive(Debug, Clone, PartialEq)]
pub struct Action {
    /// Stable and unique, `<feature>.<what>`, or `section.<feature>` for opening a section.
    pub id: SharedString,
    /// In the user's language.
    pub title: SharedString,
    pub icon: Lucide,
    /// `None` for what is no toggle.
    pub toggle: Option<Toggle>,
    pub run: Run,
}

/// The state of a toggle [`Action`] now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toggle {
    pub on: bool,
    /// The state in a word or two, in the user's language, as read under the title ("On",
    /// "Muted").
    pub word: SharedString,
}

/// What an [`Action`] does.
#[derive(Debug, Clone, PartialEq)]
pub enum Run {
    /// Runs a command, never a destructive one.
    Command(Command),
    /// Opens the section of this feature id.
    ShowTool(&'static str),
}

/// Told once whether an [`Action`] succeeded, at once or later ([`FeatureUi::run_action`]).
pub type Done = Box<dyn FnOnce(bool, &mut App)>;

/// Redraws or rebuilds what depends on a feature's state.
pub type OnChange = Rc<dyn Fn(&mut App)>;

/// What a selection action is handed, owned. No `Debug`: the text must never reach a log.
pub struct Given {
    /// The selected text.
    pub text: String,
    /// The page blocks `text` spans, as [`toolcrab_platform::SelectionRead::blocks`] tells them
    /// (ends ascending, on char boundaries of `text`, the last one `text.len()`); empty when none
    /// are known.
    pub blocks: Vec<toolcrab_platform::TextBlock>,
    /// Where `text` was selected; `None` for a text that comes from no selection.
    pub origin: Option<Origin>,
}

/// Where a selected text was selected, as the gesture that selected it tells. It holds no text.
#[derive(Debug, Clone, PartialEq)]
pub struct Origin {
    /// The app in front when the selection was read or its Copy offered.
    pub pid: Option<toolcrab_platform::Pid>,
    /// The app it was selected in, when known.
    pub app: Option<toolcrab_platform::AppId>,
    /// Whether the place it was selected in takes text.
    pub editability: toolcrab_platform::Editability,
    /// The selection's rect, when the app tells one; global logical points, origin top left.
    pub rect: Option<toolcrab_platform::ScreenRect>,
    /// Where the selecting button went up; global logical points, origin top left.
    pub pointer: (f64, f64),
}

/// An action a feature offers on a selected text ([`FeatureUi::selection_actions`]). Not a
/// command: it runs only in the app.
#[derive(Clone)]
pub struct SelectionAction {
    /// Stable id, `<feature>.<what>`, `<feature>` the id of the [`FeatureUi`] that offers it.
    pub id: &'static str,
    /// The key of its title ([`key!`](crate::key)).
    pub title_key: &'static str,
    /// The key of its tooltip ([`key!`](crate::key)): what a click does, in other words than its
    /// title.
    pub hint_key: &'static str,
    pub icon: Lucide,
    /// Its place among the ready actions on a selection (lower first; equal ones in registry
    /// order).
    pub rank: u32,
    /// Whether it can run now; asked each time the actions are shown, on the main thread.
    pub ready: Rc<dyn Fn(&App) -> bool>,
    /// Runs it on the text, on the main thread; it must not block.
    pub run: RunOnGiven,
}

/// Runs a selection action on what it is handed ([`SelectionAction::run`]).
pub type RunOnGiven = Rc<dyn Fn(Given, &mut App)>;

/// Read aloud's action on a selected text, named here so the quick action of that name shows it
/// the same way.
pub mod read_given {
    use crate::Lucide;

    /// Its id ([`SelectionAction::id`](super::SelectionAction::id)).
    pub const ID: &str = "read_aloud.read_given";
    /// The key of its title.
    pub const TITLE_KEY: &str = crate::key!("settings.pages.read_aloud");
    /// The key of its tooltip.
    pub const HINT_KEY: &str = crate::key!("read_aloud.quick.read_selection");
    pub const ICON: Lucide = Lucide::TextQuote;
    /// Its rank ([`SelectionAction::rank`](super::SelectionAction::rank)): first, before the
    /// actions of later features.
    pub const RANK: u32 = 10;
}

/// The UI of one feature. Every method has a default, so a feature declares only what it shows.
pub trait FeatureUi {
    /// The feature id ([`toolcrab_core::Feature::id`]).
    fn id(&self) -> &'static str;

    /// Registers the feature's key bindings; once, at app start, after gpui-component's own (so
    /// the feature's win), before any window.
    fn init(&self, _cx: &mut App) {}

    /// The global hotkey that opens this feature's section ([`FeatureUi::hotkey_opens`]), as its
    /// settings say: `None` when the feature has none; an empty text is one without a key, which a
    /// desktop that assigns the keys still lists for the user to set.
    fn hotkey(&self, _cx: &App) -> Option<String> {
        None
    }

    /// Called when that hotkey is pressed: `true` when the feature handled the press itself, so
    /// nothing is opened; `false` opens the feature's section where [`FeatureUi::hotkey_opens`]
    /// says.
    fn hotkey_action(&self, _cx: &mut App) -> bool {
        false
    }

    /// Where the hotkey shows the section: a tab of the menu-bar panel, or
    /// [`Presentation::Centre`], a window of its own in the centre of the screen, which only the
    /// launcher has.
    fn hotkey_opens(&self) -> Presentation {
        Presentation::Popover
    }

    /// The mark the feature wants on the tray icon now (`None`: none);
    /// [`FeatureUi::observe_quick`] tells when it may have changed. Which marks show, and in what
    /// order, is the app's call.
    fn tray_mark(&self, _cx: &App) -> Option<toolcrab_platform::TrayMark> {
        None
    }

    /// Creates the feature's models and applies its saved settings; once, at app start,
    /// before any window and before the features start.
    fn install(&self, _cx: &mut App) {}

    fn section(&self) -> Option<SectionSpec> {
        None
    }

    /// The section's height before its view exists (a new popover starts with an empty search).
    fn first_height(&self, _cx: &App) -> f32 {
        0.0
    }

    /// The share of the visible screen height the popover may grow to for this section.
    fn popover_screen_fraction(&self) -> f32 {
        crate::tokens::POPOVER_MAX_SCREEN_FRACTION
    }

    fn build_section(
        &self,
        _at: &SectionContext,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Option<Section> {
        None
    }

    fn quick_items(&self) -> Vec<QuickSpec> {
        Vec::new()
    }

    /// The actions that work now, on this system and in the feature's present state; asked only
    /// while the feature runs.
    fn actions(&self, _cx: &App) -> Vec<Action> {
        Vec::new()
    }

    /// Runs `command` of one of its [`FeatureUi::actions`] as the user, sent from a section shown
    /// in `from`, and tells `done`. A feature whose command must run without the panels
    /// ([`host::close_before`]) overrides it with the way its own button waits for them.
    fn run_action(&self, command: Command, from: Presentation, done: Done, cx: &mut App) {
        let succeeded = host::dispatch_from(from, command, cx);
        done(succeeded, cx);
    }

    /// The actions it offers on a selected text, ready or not.
    fn selection_actions(&self) -> Vec<SelectionAction> {
        Vec::new()
    }

    /// The shape of item `id` while the feature is idle.
    fn quick_shape(&self, _id: &str) -> QuickShape {
        QuickShape::TOGGLE
    }

    /// The shape [`FeatureUi::build_quick`] gives item `id` now (it may change with the feature's
    /// state).
    fn quick_shape_now(&self, id: &str, _cx: &App) -> QuickShape {
        self.quick_shape(id)
    }

    /// The views of those of `ids` that are this feature's, in any order. `show_section` opens
    /// a tab of the panel they sit in.
    fn build_quick(
        &self,
        _ids: &[&str],
        _show_section: &ShowSection,
        _cx: &mut App,
    ) -> Vec<QuickItem> {
        Vec::new()
    }

    /// The quick items that show by themselves now.
    fn automatic_quick(&self, _cx: &App) -> Vec<Automatic> {
        Vec::new()
    }

    fn widgets(&self) -> Vec<WidgetSpec> {
        Vec::new()
    }

    /// The compact view of widget `name`.
    fn build_widget(
        &self,
        _name: &str,
        _show_section: &ShowSection,
        _cx: &mut App,
    ) -> Option<AnyView> {
        None
    }

    /// Its place among the attention sources (lower first).
    fn attention_rank(&self) -> u32 {
        u32::MAX
    }

    /// The feature's attention items now ([`Item::source`] is the feature id).
    fn attention(&self, _cx: &App) -> Vec<Item> {
        Vec::new()
    }

    /// Calls `on_change` when the feature's attention items or sidebar badge may have changed.
    fn observe_attention(&self, _on_change: OnChange, _cx: &mut App) -> Option<Subscription> {
        None
    }

    /// Calls `on_change` when its automatic quick items, their shapes, its tray mark or its
    /// [`FeatureUi::actions`] may have changed.
    fn observe_quick(&self, _on_change: OnChange, _cx: &mut App) -> Option<Subscription> {
        None
    }

    /// Whether the running feature needs the Accessibility permission now.
    fn needs_accessibility(&self, _cx: &App) -> bool {
        false
    }

    /// Whether the running feature needs the microphone permission now.
    fn needs_microphone(&self, _cx: &App) -> bool {
        false
    }

    /// Whether the running feature may post system notifications now: `Some(true)` when they are
    /// the only way its notices show, so a refused permission is warned about.
    fn posts_notifications(&self, _cx: &App) -> Option<bool> {
        None
    }

    /// Whether its tab and its tool's sidebar row carry the warning mark now (something to set
    /// up there); [`FeatureUi::observe_attention`] tells when it may have changed.
    fn tab_mark(&self, _cx: &App) -> bool {
        false
    }

    /// Whether its tool's row in the main window's sidebar ends with a [`FeatureUi::badge`].
    fn has_badge(&self) -> bool {
        false
    }

    /// The count after its tool's name in the main window's sidebar (shown when above 0).
    fn badge(&self, _cx: &App) -> Option<usize> {
        None
    }

    /// The feature's settings for the registry (`settings.list`, `settings.set`).
    fn settings(&self) -> Vec<SettingSpec> {
        Vec::new()
    }

    fn settings_page(&self) -> Option<PageSpec> {
        None
    }

    /// What applies a stored change of `key` at once, in `[<id>]` or another section its
    /// [`FeatureUi::settings`] declare; a function that does nothing when nothing needs to, `None`
    /// for a key it does not know.
    fn live(&self, _key: &str) -> Option<fn(&mut App)> {
        None
    }
}

/// Builds the UI of a feature.
pub trait HasUi {
    fn ui(&self) -> Rc<dyn FeatureUi>;
}

/// The UI of every feature, in registration order.
#[derive(Clone, Default)]
pub struct UiRegistry(pub Vec<Rc<dyn FeatureUi>>);

impl Global for UiRegistry {}

impl UiRegistry {
    pub fn get(&self, id: &str) -> Option<&Rc<dyn FeatureUi>> {
        self.0.iter().find(|ui| ui.id() == id)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Rc<dyn FeatureUi>> {
        self.0.iter()
    }

    /// The features with a section, in registration order (the default tab order).
    pub fn section_ids(&self) -> Vec<&'static str> {
        self.0
            .iter()
            .filter(|ui| ui.section().is_some())
            .map(|ui| ui.id())
            .collect()
    }

    /// Every quick item, the automatic-only ones too, by rank.
    pub fn quick_items(&self) -> Vec<QuickSpec> {
        let mut items: Vec<QuickSpec> = self.0.iter().flat_map(|ui| ui.quick_items()).collect();
        items.sort_by_key(|item| item.rank);
        items
    }

    /// The running features' actions, then one that opens each running feature's section, both
    /// in registry order; the section of `shown_in`, the feature that lists them, is left out.
    pub fn actions(&self, shown_in: &str, cx: &App) -> Vec<Action> {
        let running = || self.0.iter().filter(|ui| host::is_running(cx, ui.id()));
        let sections = running().filter(|ui| ui.id() != shown_in).filter_map(|ui| {
            let section = ui.section()?;
            Some(Action {
                id: format!("section.{}", ui.id()).into(),
                title: t!(section.title_key).into(),
                icon: section.icon,
                toggle: None,
                run: Run::ShowTool(ui.id()),
            })
        });
        running()
            .flat_map(|ui| ui.actions(cx))
            .chain(sections)
            .collect()
    }

    /// Runs `action` as the user, from a section shown in `from`, and tells `done`.
    ///
    /// Decision record: `docs/adr/0056-deferred-window-updates.md`.
    pub fn run(&self, action: Action, from: Presentation, done: Done, cx: &mut App) {
        let command = match action.run {
            Run::Command(command) => command,
            Run::ShowTool(id) => {
                return cx.defer(move |cx| {
                    host::show_tool(id, cx);
                    done(true, cx);
                });
            }
        };
        let owner = action.id.split('.').next().unwrap_or_default();
        match self.get(owner) {
            Some(ui) => ui.run_action(command, from, done, cx),
            None => {
                log::error!("no feature runs the action {}", action.id);
                done(false, cx);
            }
        }
    }

    /// Every selection action, by rank, equal ranks in registry order.
    pub fn selection_actions(&self) -> Vec<SelectionAction> {
        let mut actions: Vec<SelectionAction> = self
            .0
            .iter()
            .flat_map(|ui| ui.selection_actions())
            .collect();
        actions.sort_by_key(|action| action.rank);
        actions
    }

    /// Every widget with the feature it needs, by rank.
    pub fn widgets(&self) -> Vec<(WidgetSpec, &'static str)> {
        let mut widgets: Vec<(WidgetSpec, &'static str)> = self
            .0
            .iter()
            .flat_map(|ui| ui.widgets().into_iter().map(|widget| (widget, ui.id())))
            .collect();
        widgets.sort_by_key(|(widget, _)| widget.rank);
        widgets
    }

    /// The features' settings pages, by rank.
    pub fn pages(&self) -> Vec<PageSpec> {
        let mut pages: Vec<PageSpec> = self.0.iter().filter_map(|ui| ui.settings_page()).collect();
        pages.sort_by_key(|page| page.rank);
        pages
    }

    /// The feature that owns quick item `id` (`<feature>.<what>`, or the feature id).
    pub fn owner_of_quick(&self, id: &str) -> Option<&Rc<dyn FeatureUi>> {
        self.0
            .iter()
            .find(|ui| ui.quick_items().iter().any(|item| item.id == id))
    }
}

/// Every selection action of the app's features, by rank, equal ranks in registry order; none
/// without a registry.
pub fn registered_actions(cx: &App) -> Vec<SelectionAction> {
    cx.try_global::<UiRegistry>()
        .map(UiRegistry::selection_actions)
        .unwrap_or_default()
}

/// The registered selection action `id`, while it is ready.
pub fn ready_action(id: &str, cx: &App) -> Option<SelectionAction> {
    registered_actions(cx)
        .into_iter()
        .find(|action| action.id == id && (action.ready)(cx))
}

/// Runs `action` on `given` while it is ready, else nothing but a debug line; whether it ran.
pub fn run_if_ready(action: &SelectionAction, given: Given, cx: &mut App) -> bool {
    let ready = (action.ready)(cx);
    if ready {
        (action.run)(given, cx);
    } else {
        log::debug!("{} is no longer ready, not run", action.id);
    }
    ready
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use serde_json::json;

    use super::*;
    use crate::testing::{quiet_host, register};

    fn action(id: &'static str, ready: bool) -> SelectionAction {
        SelectionAction {
            id,
            title_key: read_given::TITLE_KEY,
            hint_key: read_given::HINT_KEY,
            icon: read_given::ICON,
            rank: read_given::RANK,
            ready: Rc::new(move |_| ready),
            run: Rc::new(|_, _| {}),
        }
    }

    #[gpui::test]
    fn ready_action_finds_the_registered_action_by_id_only_while_it_is_ready(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            assert!(ready_action("a.ready", cx).is_none(), "no registry");
            register(
                vec![action("a.ready", true), action("b.waiting", false)],
                cx,
            );
            let found = ready_action("a.ready", cx).map(|action| action.id);
            assert_eq!(found, Some("a.ready"));
            assert!(ready_action("b.waiting", cx).is_none(), "not ready");
            assert!(ready_action("c.missing", cx).is_none(), "not registered");
        });
    }

    /// A feature with one action, and a section when `section`.
    struct Acts {
        id: &'static str,
        section: bool,
    }

    impl FeatureUi for Acts {
        fn id(&self) -> &'static str {
            self.id
        }

        fn section(&self) -> Option<SectionSpec> {
            self.section.then_some(SectionSpec {
                title_key: crate::key!("timer.section.title"),
                icon: Lucide::Timer,
                shows_clipboard: false,
            })
        }

        fn actions(&self, _: &App) -> Vec<Action> {
            vec![Action {
                id: format!("{}.go", self.id).into(),
                title: "Go".into(),
                icon: Lucide::Play,
                toggle: Some(Toggle {
                    on: true,
                    word: "On".into(),
                }),
                run: Run::Command(Command::new("x.go", json!({}))),
            }]
        }
    }

    /// What the host was asked to do.
    #[derive(Default)]
    struct Asked(Vec<String>);

    impl Global for Asked {}

    #[gpui::test]
    fn run_gives_the_command_to_its_feature_and_shows_a_tool_after_the_click(
        cx: &mut TestAppContext,
    ) {
        use std::cell::RefCell;
        let told = Rc::new(RefCell::new(Vec::new()));
        let action = |id: &'static str, run| Action {
            id: id.into(),
            title: "Go".into(),
            icon: Lucide::Play,
            toggle: None,
            run,
        };
        let command = |name: &str| Run::Command(Command::new(name, json!({})));
        cx.update(|cx| {
            cx.set_global(Asked::default());
            cx.set_global(host::Host {
                dispatch: |command, cx| {
                    let accepted = command.name == "timer.go";
                    cx.global_mut::<Asked>().0.push(command.name);
                    accepted
                },
                show_tool: |id, cx| cx.global_mut::<Asked>().0.push(id.into()),
                ..quiet_host()
            });
            let uis = UiRegistry(vec![Rc::new(Acts {
                id: "timer",
                section: true,
            })]);
            for (action, now) in [
                (action("timer.go", command("timer.go")), Some(true)),
                (action("timer.no", command("timer.no")), Some(false)),
                (action("gone.go", command("timer.go")), Some(false)),
                (action("section.timer", Run::ShowTool("timer")), None),
            ] {
                let tell = told.clone();
                let done: Done = Box::new(move |ok, _| tell.borrow_mut().push(ok));
                uis.run(action, Presentation::Window, done, cx);
                assert_eq!(told.borrow_mut().pop(), now);
            }
            assert_eq!(cx.global::<Asked>().0, ["timer.go", "timer.no"]);
        });
        assert_eq!(*told.borrow(), [true], "the tool");
        cx.read(|cx| assert_eq!(cx.global::<Asked>().0[2..], ["timer"]));
    }

    #[gpui::test]
    fn actions_are_the_running_features_then_their_sections_but_the_listing_one(
        cx: &mut TestAppContext,
    ) {
        let acts = |id, section| Rc::new(Acts { id, section }) as Rc<dyn FeatureUi>;
        let uis = UiRegistry(vec![
            acts("lister", true),
            acts("stopped", true),
            acts("bare", false),
            acts("timer", true),
        ]);
        let ids = |uis: &UiRegistry, shown_in: &str, cx: &App| -> Vec<String> {
            uis.actions(shown_in, cx)
                .iter()
                .map(|action| action.id.to_string())
                .collect()
        };
        cx.update(|cx| {
            cx.set_global(host::Host {
                is_running: |_, id| id != "stopped",
                ..quiet_host()
            });
            assert_eq!(
                ids(&uis, "lister", cx),
                ["lister.go", "bare.go", "timer.go", "section.timer"]
            );
            assert_eq!(
                uis.actions("lister", cx).last(),
                Some(&Action {
                    id: "section.timer".into(),
                    title: "Timer".into(),
                    icon: Lucide::Timer,
                    toggle: None,
                    run: Run::ShowTool("timer"),
                })
            );
            assert!(ids(&uis, "timer", cx).contains(&"section.lister".to_string()));
            assert!(ids(&UiRegistry::default(), "lister", cx).is_empty());

            cx.set_global(host::Host {
                is_running: |_, _| false,
                ..quiet_host()
            });
            assert!(ids(&uis, "lister", cx).is_empty(), "nothing runs");
        });
    }
}
