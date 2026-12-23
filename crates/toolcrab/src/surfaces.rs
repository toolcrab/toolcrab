//! What the popover, the island and the main window show, without a window: the tabs, the
//! tools, the quick strips, the island's sections and the widget panels, computed by the pure
//! functions the UI itself calls over a session's running features. The contract tests check
//! that no shown item belongs to a feature whose capability the session lacks.

use toolcrab_core::Settings;
use toolcrab_island::IslandSettings;
use toolcrab_platform::{Capabilities, Capability, Support};
use toolcrab_ui::feature::Automatic;
use toolcrab_ui::host::read_section;

use crate::widgets::{self, Widget};

/// Every surface's shown ids, in order.
#[derive(Debug, PartialEq)]
struct Shown {
    tabs: Vec<&'static str>,
    tools: Vec<&'static str>,
    popover_quick: Vec<&'static str>,
    island_quick: Vec<&'static str>,
    island_sections: Vec<&'static str>,
    island_widgets: Vec<&'static str>,
    home_widgets: Vec<&'static str>,
}

/// What shows with `settings` where the session offers `capabilities`. `automatic`: every quick
/// item shows by itself too (a timer exists, something plays).
fn shown(settings: &Settings, capabilities: &Capabilities, automatic: bool) -> Shown {
    let automatic: Vec<Automatic> = if automatic {
        crate::quick::items()
            .into_iter()
            .map(|item| Automatic {
                id: item.id,
                widget: None,
            })
            .collect()
    } else {
        Vec::new()
    };
    shown_with(settings, capabilities, &automatic)
}

/// What shows while no timer exists and nothing plays: the media controls show by themselves
/// only where no feature hears the apps (the audio feature installs the playback source only
/// where it is available).
fn shown_idle(settings: &Settings, capabilities: &Capabilities) -> Shown {
    let hears = capabilities.offers(crate::features::needs("audio"));
    let automatic = toolcrab_media::ui::contract::automatic(hears.then_some(false));
    shown_with(settings, capabilities, &automatic)
}

/// What shows with `settings` where the session offers `capabilities`, with `automatic` the
/// quick items that show by themselves now. The running features are those `Registry::sync`
/// starts: on (the app's `feature_enabled`) and available (its capability offered;
/// `toolcrab_core`'s tests pin that).
fn shown_with(settings: &Settings, capabilities: &Capabilities, automatic: &[Automatic]) -> Shown {
    let running =
        |id: &str| settings.feature_enabled(id) && capabilities.offers(crate::features::needs(id));
    let uis = crate::features::uis();
    let tabs = crate::popover::running_sections_in(settings, running);
    let tools = crate::main_window::tool_ids(&tabs);
    let quick_available = crate::quick::available_in(&uis, running, capabilities);
    let widgets_available = widgets::available_in(running, capabilities);
    let panel = |place: widgets::Place| -> Vec<Widget> {
        widgets::shown_in(place, settings, &widgets_available)
            .into_iter()
            .map(|(widget, _)| widget)
            .collect()
    };
    let island_panel = panel(widgets::Place::Island);
    let quick = |place: crate::quick::Place, panel: &[Widget]| {
        crate::quick::shown_in(
            place,
            settings,
            &uis,
            &quick_available,
            automatic.to_vec(),
            panel,
            false,
        )
    };
    let names = |list: &[Widget]| list.iter().map(|widget| widget.name()).collect();
    let island = running(toolcrab_island::ID);
    let sections = read_section::<IslandSettings>(settings, toolcrab_island::ID)
        .0
        .sections;
    Shown {
        island_sections: if island {
            toolcrab_island::shown_sections(sections.as_deref(), &tabs)
        } else {
            Vec::new()
        },
        island_quick: if island {
            quick(crate::quick::Place::Island, &island_panel)
        } else {
            Vec::new()
        },
        island_widgets: if island {
            names(&island_panel)
        } else {
            Vec::new()
        },
        popover_quick: quick(crate::quick::Place::Popover, &[]),
        home_widgets: names(&panel(widgets::Place::Home)),
        tabs,
        tools,
    }
}

/// Settings from another system: every list names every word it knows, and every feature is on.
fn everything_stored() -> Settings {
    let mut settings = Settings::default();
    let words = |words: Vec<&str>| -> Vec<String> { words.into_iter().map(String::from).collect() };
    let sections = words(crate::popover::section_ids());
    let quick = words(
        crate::quick::items()
            .into_iter()
            .map(|item| item.id)
            .collect(),
    );
    let all_widgets = words(Widget::all().into_iter().map(Widget::name).collect());
    settings.set_key(crate::tabs::SECTION, crate::tabs::KEY, sections.clone());
    settings.set_key(toolcrab_island::ID, "sections", sections);
    for place in [crate::quick::Place::Popover, crate::quick::Place::Island] {
        settings.set_key(place.section(), crate::quick::KEY, quick.clone());
    }
    for place in [widgets::Place::Island, widgets::Place::Home] {
        settings.set_key(place.section(), place.list_key(), all_widgets.clone());
    }
    for (id, _) in crate::features::needs_by_feature() {
        settings.features.insert(id.to_string(), true);
    }
    settings
}

/// The feature an id shown on a surface belongs to.
fn owner(id: &str) -> Option<&'static str> {
    let uis = crate::features::uis();
    if let Some(ui) = uis.owner_of_quick(id) {
        return Some(ui.id());
    }
    if let Some(widget) = Widget::from_name(id) {
        return Some(widget.feature());
    }
    crate::popover::section_ids()
        .into_iter()
        .find(|section| *section == id)
}

fn sessions() -> Vec<Capabilities> {
    let mut sessions = vec![Capabilities::NONE];
    sessions.extend(
        Capability::ALL.map(|capability| Capabilities::ALL.with(capability, Support::Absent)),
    );
    sessions
}

#[test]
fn no_surface_shows_an_item_of_an_absent_feature() {
    let mut checked = 0;
    for capabilities in sessions() {
        for settings in [Settings::default(), everything_stored()] {
            for automatic in [false, true] {
                let shown = shown(&settings, &capabilities, automatic);
                let all = [
                    &shown.tabs,
                    &shown.tools,
                    &shown.popover_quick,
                    &shown.island_quick,
                    &shown.island_sections,
                    &shown.island_widgets,
                    &shown.home_widgets,
                ];
                for id in all.into_iter().flatten() {
                    if *id == crate::home::ID {
                        continue;
                    }
                    let feature = owner(id).unwrap_or_else(|| panic!("`{id}` has no feature"));
                    assert!(
                        capabilities.offers(crate::features::needs(feature))
                            && capabilities.offers(crate::features::item_needs(id)),
                        "`{id}` of `{feature}` shows without its capability"
                    );
                    checked += 1;
                }
            }
        }
    }
    assert!(checked > 0);
    let none = shown(&everything_stored(), &Capabilities::NONE, true);
    assert!(
        none.island_sections.is_empty(),
        "no island without overlay windows"
    );
    assert!(
        !none.tabs.is_empty(),
        "a feature that needs nothing still shows"
    );
}

#[test]
fn an_absent_capability_hides_only_its_features_items() {
    let all = shown(&everything_stored(), &Capabilities::ALL, true);
    for capability in Capability::ALL {
        let without = Capabilities::ALL.with(capability, Support::Absent);
        let lacking = shown(&everything_stored(), &without, true);
        let kept = |full: &[&'static str], part: &[&'static str]| {
            let expected: Vec<&'static str> = full
                .iter()
                .copied()
                .filter(|id| {
                    *id == crate::home::ID
                        || (without.offers(crate::features::item_needs(id))
                            && owner(id).is_none_or(|feature| {
                                without.offers(crate::features::needs(feature))
                            }))
                })
                .collect();
            assert_eq!(part, expected, "without {capability:?}");
        };
        kept(&all.tabs, &lacking.tabs);
        kept(&all.tools, &lacking.tools);
        kept(&all.popover_quick, &lacking.popover_quick);
        if without.offers(Some(Capability::OverlayWindows)) {
            kept(&all.island_quick, &lacking.island_quick);
            kept(&all.island_sections, &lacking.island_sections);
        }
        kept(&all.home_widgets, &lacking.home_widgets);
    }
}

const TABS: [&str; 10] = [
    "clipboard",
    "launcher",
    "audio",
    "color",
    "monitor",
    "processes",
    "homebrew",
    "dictation",
    "agent_hub",
    "timer",
];
const QUICK: [&str; 8] = [
    "launcher.window",
    "audio.output_mute",
    "audio.mic_mute",
    "awake.keep",
    "clipboard.privacy",
    "dictation.dictate",
    "read_aloud.read_selection",
    "read_aloud.read_clipboard",
];

#[test]
fn with_every_capability_the_surfaces_are_as_before() {
    let shown = shown(&Settings::default(), &Capabilities::ALL, false);
    assert_eq!(
        shown,
        Shown {
            tabs: TABS.to_vec(),
            tools: [&["home"][..], &TABS].concat(),
            popover_quick: QUICK.to_vec(),
            island_quick: QUICK.to_vec(),
            island_sections: vec!["dictation", "agent_hub", "clipboard", "audio"],
            island_widgets: vec![],
            home_widgets: vec!["cpu", "gpu", "memory"],
        }
    );
}

#[test]
fn a_session_where_homebrew_cannot_exist_shows_it_nowhere() {
    let windows = Capabilities::ALL.with(Capability::Homebrew, Support::Absent);
    for settings in [Settings::default(), everything_stored()] {
        let with = shown(&settings, &Capabilities::ALL, true);
        let without = shown(&settings, &windows, true);
        for (full, part) in [
            (&with.tabs, &without.tabs),
            (&with.tools, &without.tools),
            (&with.island_sections, &without.island_sections),
        ] {
            let expected: Vec<&str> = full
                .iter()
                .copied()
                .filter(|id| *id != toolcrab_homebrew::ID)
                .collect();
            assert_eq!(part, &expected);
        }
        assert!(with.tabs.contains(&toolcrab_homebrew::ID));
    }
}

#[test]
fn a_linux_x11_session_shows_processes_only_where_procfs_reads() {
    let x11 = [
        Capability::Tray,
        Capability::GlobalHotkeys,
        Capability::SyntheticPaste,
        Capability::PasteboardWatch,
        Capability::OverlayWindows,
    ]
    .into_iter()
    .fold(Capabilities::NONE, |session, capability| {
        session.with(capability, Support::Available)
    });
    let procfs = x11.with(Capability::Processes, Support::Available);
    let with = shown(&everything_stored(), &procfs, false);
    assert!(with.tabs.contains(&"processes"), "{:?}", with.tabs);
    assert!(
        with.island_sections.contains(&"processes"),
        "{:?}",
        with.island_sections
    );
    let without = shown(&everything_stored(), &x11, false);
    assert!(!without.tabs.contains(&"processes"));
    assert!(!without.island_sections.contains(&"processes"));
    assert!(
        !without.island_sections.is_empty(),
        "the island still shows the clipboard"
    );
}

#[test]
fn a_linux_session_shows_keep_awake_and_the_colour_picker_only_where_its_bus_offers_them() {
    let x11 = Capabilities::NONE
        .with(Capability::Tray, Support::Available)
        .with(Capability::PasteboardWatch, Support::Available)
        .with(Capability::GlobalHotkeys, Support::Available)
        .with(Capability::SyntheticPaste, Support::Available)
        .with(Capability::OverlayWindows, Support::Available);
    let portal = x11
        .with(Capability::KeepAwake, Support::Available)
        .with(Capability::ColorPick, Support::Available);
    let stored = everything_stored();
    let with = shown(&stored, &portal, false);
    assert!(with.popover_quick.contains(&"awake.keep"));
    assert!(with.island_quick.contains(&"awake.keep"));
    assert!(with.tabs.contains(&"color"));
    assert!(with.island_sections.contains(&"color"));
    let without = shown(&stored, &x11, true);
    for list in [&without.popover_quick, &without.island_quick] {
        assert!(!list.contains(&"awake.keep"), "{list:?}");
    }
    for list in [&without.tabs, &without.tools, &without.island_sections] {
        assert!(!list.contains(&"color"), "{list:?}");
    }
    let defaults = shown(&Settings::default(), &portal, false);
    assert!(
        defaults.popover_quick.contains(&"awake.keep"),
        "on by default"
    );
    assert!(defaults.tabs.contains(&"color"), "on by default");
}

#[test]
fn the_shared_tab_order_moves_the_popover_tabs_but_not_the_island_sections() {
    let mut settings = Settings::default();
    settings.set_key(
        "general",
        "tab_order",
        vec!["audio", "clipboard", "dictation"],
    );
    let reordered = shown(&settings, &Capabilities::ALL, false);
    assert_eq!(reordered.tabs[..3], ["audio", "clipboard", "dictation"]);
    assert_eq!(
        reordered.island_sections,
        ["dictation", "agent_hub", "clipboard", "audio"]
    );
    settings.set_key("island", "sections", vec!["audio", "timer", "dictation"]);
    assert_eq!(
        shown(&settings, &Capabilities::ALL, false).island_sections,
        ["audio", "timer", "dictation"],
        "a saved list keeps its order"
    );
}

#[test]
fn an_island_without_audio_still_shows_a_section_by_default() {
    let no_audio = Capabilities::ALL.with(Capability::PerAppVolume, Support::Absent);
    assert_eq!(
        shown(&Settings::default(), &no_audio, false).island_sections,
        ["dictation", "agent_hub", "clipboard"]
    );
    let neither = no_audio.with(Capability::PasteboardWatch, Support::Absent);
    assert_eq!(
        shown(&Settings::default(), &neither, false).island_sections,
        ["dictation", "agent_hub"],
        "the defaults that are left"
    );
    let mut empty = Settings::default();
    empty.set_key(toolcrab_island::ID, "sections", Vec::<String>::new());
    assert!(
        shown(&empty, &no_audio, false).island_sections.is_empty(),
        "an explicit empty list stays empty"
    );
}

#[test]
fn an_item_of_its_own_need_requires_its_features_need() {
    let uis = crate::features::uis();
    let mut own = 0;
    let items = uis
        .quick_items()
        .into_iter()
        .map(|item| (item.id, uis.owner_of_quick(item.id).unwrap().id()))
        .chain(
            Widget::all()
                .into_iter()
                .map(|widget| (widget.name(), widget.feature())),
        );
    let mut apart = Vec::new();
    for (id, feature) in items {
        if let Some(needs) = crate::features::item_needs(id) {
            if needs.requires().is_none() && crate::features::needs(feature) != Some(needs) {
                apart.push(id);
                continue;
            }
            assert_eq!(needs.requires(), crate::features::needs(feature), "{id}");
            own += 1;
        }
    }
    assert_eq!(
        own, 3,
        "the GPU quick item and widget, the output-device quick item"
    );
    assert_eq!(
        apart,
        ["read_aloud.read_selection"],
        "reading the selection needs a capability beside the voice model's"
    );
}

#[test]
fn samples_without_gpu_load_show_the_monitor_with_cpu_and_memory_and_no_gpu_item() {
    let linux = Capabilities::ALL.with(Capability::GpuSample, Support::Absent);
    let defaults = shown(&Settings::default(), &linux, false);
    assert!(defaults.tabs.contains(&toolcrab_monitor::ID));
    assert!(defaults.tools.contains(&toolcrab_monitor::ID));
    assert_eq!(defaults.home_widgets, ["cpu", "memory"]);
    let stored = shown(&everything_stored(), &linux, true);
    assert!(stored.island_sections.contains(&toolcrab_monitor::ID));
    for quick in [&stored.popover_quick, &stored.island_quick] {
        assert!(quick.contains(&"monitor.memory"), "{quick:?}");
        assert!(!quick.contains(&"monitor.gpu"), "{quick:?}");
    }
    for widgets in [&stored.island_widgets, &stored.home_widgets] {
        assert!(
            widgets.contains(&"cpu") && widgets.contains(&"memory"),
            "{widgets:?}"
        );
        assert!(!widgets.contains(&"gpu"), "{widgets:?}");
    }
    let full = shown(&everything_stored(), &Capabilities::ALL, true);
    assert!(full.popover_quick.contains(&"monitor.gpu"));
    assert!(full.home_widgets.contains(&"gpu"));
}

#[test]
fn a_linux_session_shows_the_media_controls_only_with_the_media_keys() {
    let linux = [
        Capability::Tray,
        Capability::GlobalHotkeys,
        Capability::SyntheticPaste,
        Capability::PasteboardWatch,
        Capability::OverlayWindows,
    ]
    .into_iter()
    .fold(Capabilities::NONE, |session, capability| {
        session.with(capability, Support::Available)
    });
    let media = linux.with(Capability::MediaKeys, Support::Available);
    let with = shown(&everything_stored(), &media, true);
    let without = shown(&everything_stored(), &linux, true);
    for (place, list) in [
        ("popover quick", &with.popover_quick),
        ("island quick", &with.island_quick),
        ("island widgets", &with.island_widgets),
        ("home widgets", &with.home_widgets),
    ] {
        assert!(list.contains(&"media"), "{place}: {list:?}");
    }
    let all = |shown: &Shown| {
        let mut ids: Vec<&str> = [
            &shown.tabs,
            &shown.tools,
            &shown.popover_quick,
            &shown.island_quick,
            &shown.island_sections,
            &shown.island_widgets,
            &shown.home_widgets,
        ]
        .into_iter()
        .flatten()
        .copied()
        .collect();
        ids.sort_unstable();
        ids
    };
    assert!(!all(&without).contains(&"media"), "{without:?}");
    let mut added = all(&without);
    added.extend(["media"; 4]);
    added.sort_unstable();
    assert_eq!(all(&with), added, "the media keys add only the media items");
}

/// The Linux session of the bug: the session bus offers the media keys, nothing hears the apps.
fn linux_with_media() -> Capabilities {
    [
        Capability::Tray,
        Capability::GlobalHotkeys,
        Capability::SyntheticPaste,
        Capability::MediaKeys,
        Capability::KeepAwake,
        Capability::ColorPick,
        Capability::PasteboardWatch,
        Capability::OverlayWindows,
        Capability::SystemSample,
        Capability::Processes,
    ]
    .into_iter()
    .fold(Capabilities::NONE, |session, capability| {
        session.with(capability, Support::Available)
    })
}

#[test]
fn by_default_the_media_controls_show_where_nothing_hears_what_plays() {
    let defaults = Settings::default();
    let linux = shown_idle(&defaults, &linux_with_media());
    assert!(linux.popover_quick.contains(&"media"), "{linux:?}");
    assert!(linux.island_quick.contains(&"media"), "{linux:?}");
    assert!(
        !linux.home_widgets.contains(&"media"),
        "not a Home default on any system"
    );

    let mac = shown_idle(&defaults, &Capabilities::ALL);
    assert!(
        !mac.popover_quick.contains(&"media"),
        "only while something plays: {mac:?}"
    );
    assert!(!mac.island_quick.contains(&"media"), "{mac:?}");
    let playing = shown_with(
        &defaults,
        &Capabilities::ALL,
        &toolcrab_media::ui::contract::automatic(Some(true)),
    );
    assert!(playing.popover_quick.contains(&"media"), "{playing:?}");
    assert!(playing.island_quick.contains(&"media"), "{playing:?}");
    assert!(!playing.home_widgets.contains(&"media"), "{playing:?}");

    let mut island_panel = Settings::default();
    island_panel.set_key(
        widgets::Place::Island.section(),
        widgets::Place::Island.list_key(),
        vec!["media".to_string()],
    );
    let paneled = shown_idle(&island_panel, &linux_with_media());
    assert!(paneled.island_widgets.contains(&"media"), "{paneled:?}");
    assert!(
        !paneled.island_quick.contains(&"media"),
        "not twice in the island"
    );
    assert!(paneled.popover_quick.contains(&"media"), "{paneled:?}");
}

#[test]
fn by_default_no_surface_shows_media_without_the_media_keys() {
    let defaults = Settings::default();
    for session in [
        linux_with_media().with(Capability::MediaKeys, Support::Absent),
        Capabilities::ALL.with(Capability::MediaKeys, Support::Absent),
    ] {
        for shown in [
            shown_idle(&defaults, &session),
            shown_with(
                &defaults,
                &session,
                &toolcrab_media::ui::contract::automatic(None),
            ),
        ] {
            for list in [
                &shown.tabs,
                &shown.tools,
                &shown.popover_quick,
                &shown.island_quick,
                &shown.island_sections,
                &shown.island_widgets,
                &shown.home_widgets,
            ] {
                assert!(!list.contains(&"media"), "{shown:?}");
            }
        }
    }
}
