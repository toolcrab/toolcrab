//! The audio feature's [`FeatureUi`]: the mixer section, the mute and output quick items, the
//! output-device widget, the Audio settings page, and the playback source the media controls read
//! (only where the feature is available).

use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{AnyElement, AnyView, App, Entity, Global, SharedString, Subscription, Window};
use gpui_component::button::Button;
use gpui_component::setting::RenderOptions;
use gpui_component::{Disableable, Sizable};
use serde_json::json;
use toolcrab_core::{Command, Settings};
use toolcrab_platform::AudioSide;
use toolcrab_ui::clicks::OnFirstClick;
use toolcrab_ui::feature::{
    Action, Done, FeatureUi, HasUi, OnChange, QuickSpec, Run, SectionContext, SectionSpec, Toggle,
    WidgetSpec,
};
use toolcrab_ui::playback::{PlaybackSource, PlayingApp};
use toolcrab_ui::settings_page::{Control, Group, PageSpec, Row, Text, capped};
use toolcrab_ui::{Lucide, Presentation, QuickItem, Section, ShowSection, host, key, t};

use super::{AudioModel, MIC_MUTE_ID, OUTPUT_ID, OUTPUT_MUTE_ID, logic};
use crate::service::VolumeStore;
use crate::{AudioFeature, AudioHandle, AudioSettings, MIC_MUTE, MUTE_ALL, MixerLayout, SortMode};

pub(super) const ID: &str = "audio";
const OUTPUT_WIDGET: &str = "output";

/// The app list of the audio feature as a GPUI entity.
pub struct AudioUi(pub Entity<AudioModel>);

impl Global for AudioUi {}

fn model(cx: &App) -> Entity<AudioModel> {
    cx.global::<AudioUi>().0.clone()
}

/// The `[audio]` section; a key that does not fit takes its default alone.
fn audio_settings(cx: &App) -> AudioSettings {
    host::section(cx, ID)
}

/// Saves `[audio] sort` (keeping the section's other keys).
fn save_sort_mode(mode: SortMode, cx: &mut App) {
    host::update(cx, |settings| {
        settings.set_key(ID, "sort", mode.as_config())
    });
}

fn save_mixer_order(order: Vec<String>, cx: &mut App) {
    host::update(cx, |settings| settings.set_key(ID, "order", order));
}

fn save_listen_mic(on: bool, cx: &mut App) {
    host::update(cx, |settings| settings.set_key(ID, "listen_mic", on));
}

fn apply_listen_mic(cx: &mut App) {
    let on = audio_settings(cx).listen_mic;
    model(cx).read(cx).handle().set_mic_listening(on);
    model(cx).update(cx, |_, cx| cx.notify());
}

fn save_device_controls(open: bool, cx: &mut App) {
    host::update(cx, |settings| {
        settings.set_key(ID, "device_controls_open", open)
    });
}

fn apply_device_controls(cx: &mut App) {
    let open = audio_settings(cx).device_controls_open;
    model(cx).read(cx).handle().set_device_controls_open(open);
    model(cx).update(cx, |_, cx| cx.notify());
}

fn apply_layout(cx: &mut App) {
    let layout = audio_settings(cx).layout();
    model(cx).update(cx, |model, cx| model.set_layout(layout, cx));
}

fn apply_strip_scroll_to_panel(cx: &mut App) {
    let on = audio_settings(cx).strip_scroll_to_panel;
    model(cx).update(cx, |model, _| model.set_strip_scroll_to_panel(on));
}

/// Saves `[audio] strip_selected` (empty for none).
fn save_strip_selected(key: Option<String>, cx: &mut App) {
    host::update(cx, |settings| {
        settings.set_key(ID, "strip_selected", key.unwrap_or_default())
    });
}

fn apply_strip_selected(cx: &mut App) {
    let key = audio_settings(cx).strip_selected();
    model(cx).update(cx, |model, cx| model.set_strip_selected(key, cx));
}

fn layout_label(layout: MixerLayout) -> String {
    match layout {
        MixerLayout::Rows => t!("settings.audio.layout_rows"),
        MixerLayout::Strips => t!("settings.audio.layout_strips"),
    }
}

fn apply_allow_call_apps(cx: &mut App) {
    let on = audio_settings(cx).allow_call_apps;
    model(cx).read(cx).handle().set_call_apps_allowed(on);
    model(cx).update(cx, |_, cx| cx.notify());
}

fn apply_boost_above_100(cx: &mut App) {
    let on = audio_settings(cx).boost_above_100;
    model(cx).read(cx).handle().set_boost_allowed(on);
    model(cx).update(cx, |_, cx| cx.notify());
}

fn apply_master_equalizer_on(cx: &mut App) {
    let on = audio_settings(cx).master_equalizer_on;
    model(cx).read(cx).handle().set_master_equalizer_on(on);
    model(cx).update(cx, |_, cx| cx.notify());
}

/// Turns the master equalizer on once for a user whose saved master played before
/// `[audio] master_equalizer_on` existed ([`crate::turns_master_on`]), and saves that. Nothing
/// while the config file is unread: the user's word may be in it.
fn keep_playing_master(store: Option<&VolumeStore>, cx: &mut App) {
    if host::loaded_at_start(cx)
        && store.is_some_and(|store| crate::turns_master_on(host::settings(cx), store))
    {
        host::update(cx, |settings| {
            settings.set_key(ID, crate::MASTER_ON_KEY, true)
        });
    }
}

fn apply_mixer_order(cx: &mut App) {
    let order = audio_settings(cx).order;
    model(cx).update(cx, |model, cx| model.set_manual_order(order, cx));
}

fn apply_sort_mode(cx: &mut App) {
    let mode = audio_settings(cx).sort_mode();
    model(cx).update(cx, |model, cx| model.set_sort_mode(mode, cx));
}

/// The reset button's label with the number of saved entries.
fn reset_label(saved: usize) -> String {
    toolcrab_ui::tn!("settings.audio.reset_volumes", saved as u64)
}

/// The mixer's apps for the media controls.
pub struct Playback;

impl PlaybackSource for Playback {
    fn running(&self, cx: &App) -> bool {
        host::is_running(cx, ID)
    }

    fn apps(&self, cx: &App) -> Vec<PlayingApp> {
        model(cx)
            .read(cx)
            .apps()
            .iter()
            .map(|app| PlayingApp {
                name: app.name.clone(),
                playing: app.playing,
                audible: app.audible,
            })
            .collect()
    }

    fn played_at(&self, cx: &App) -> Option<Instant> {
        model(cx).read(cx).played_at()
    }

    fn refresh(&self, cx: &mut App) {
        model(cx).update(cx, |model, cx| model.refresh(cx));
    }

    fn keep_metering(&self, cx: &App) {
        model(cx).read(cx).handle().keep_metering();
    }

    fn refresh_every(&self) -> Duration {
        logic::LEVEL_REFRESH
    }

    fn on_screen(&self, since: Duration) -> bool {
        logic::on_screen(since)
    }

    fn shown_within(&self) -> Duration {
        logic::SHOWN_WITHIN
    }

    fn observe(&self, on_change: Rc<dyn Fn(&mut App)>, cx: &mut App) -> Option<Subscription> {
        let model = model(cx);
        Some(cx.observe(&model, move |_, cx| on_change(cx)))
    }
}

pub struct AudioFeatureUi {
    handle: AudioHandle,
    /// The feature is available on this system, so it can hear the apps.
    hears: bool,
}

impl HasUi for AudioFeature {
    fn ui(&self) -> Rc<dyn FeatureUi> {
        Rc::new(AudioFeatureUi {
            handle: self.audio_handle(),
            hears: toolcrab_core::Feature::available(self),
        })
    }
}

impl FeatureUi for AudioFeatureUi {
    fn id(&self) -> &'static str {
        ID
    }

    fn init(&self, cx: &mut App) {
        super::init(cx);
    }

    fn install(&self, cx: &mut App) {
        if self.handle.equalizer_offered() {
            keep_playing_master(crate::volume_store().ok().as_ref(), cx);
        }
        let model = AudioModel::new(self.handle.clone(), cx);
        let audio_config = audio_settings(cx);
        let (layout, strip_selected) = (audio_config.layout(), audio_config.strip_selected());
        model.update(cx, |model, cx| {
            model.set_sort_mode(audio_config.sort_mode(), cx);
            model.set_on_sort_change(Rc::new(save_sort_mode));
            model.set_manual_order(audio_config.order, cx);
            model.set_on_order_change(Rc::new(save_mixer_order));
            model.handle().set_mic_listening(audio_config.listen_mic);
            model.set_on_listen_change(Rc::new(save_listen_mic));
            model
                .handle()
                .set_device_controls_open(audio_config.device_controls_open);
            model.set_on_controls_change(Rc::new(save_device_controls));
            model.set_layout(layout, cx);
            model.set_strip_selected(strip_selected, cx);
            model.set_strip_scroll_to_panel(audio_config.strip_scroll_to_panel);
            model.set_on_strip_select(Rc::new(save_strip_selected));
            model
                .handle()
                .set_call_apps_allowed(audio_config.allow_call_apps);
            model
                .handle()
                .set_boost_allowed(audio_config.boost_above_100);
            model
                .handle()
                .set_master_equalizer_on(audio_config.master_equalizer_on);
        });
        cx.set_global(AudioUi(model));
        if self.hears {
            cx.set_global(toolcrab_ui::playback::Playback(Rc::new(Playback)));
        }
    }

    fn section(&self) -> Option<SectionSpec> {
        Some(SectionSpec {
            title_key: key!("audio.section.title"),
            icon: Lucide::SlidersHorizontal,
            shows_clipboard: false,
        })
    }

    fn first_height(&self, cx: &App) -> f32 {
        let width = host::expected_width(cx, Presentation::Popover, None);
        cx.global::<AudioUi>()
            .0
            .read(cx)
            .wanted_height(width, Presentation::Popover, cx)
    }

    fn popover_screen_fraction(&self) -> f32 {
        logic::POPOVER_SCREEN_FRACTION
    }

    fn build_section(
        &self,
        at: &SectionContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Section> {
        let model = model(cx);
        let expected = host::expected_width(cx, at.presentation, None);
        Some(super::section(model, expected, at.presentation, window, cx))
    }

    fn quick_items(&self) -> Vec<QuickSpec> {
        vec![
            QuickSpec {
                id: OUTPUT_MUTE_ID,
                title_key: key!("audio.quick.output_mute.title"),
                rank: 10,
                default: true,
                actions: &["audio.mute_all", "audio.status"],
                needs: None,
                automatic_only: false,
            },
            QuickSpec {
                id: MIC_MUTE_ID,
                title_key: key!("audio.quick.mic_mute.title"),
                rank: 20,
                default: true,
                actions: &["audio.mic_mute", "audio.status"],
                needs: None,
                automatic_only: false,
            },
            QuickSpec {
                id: OUTPUT_ID,
                title_key: key!("audio.quick.output.title"),
                rank: 100,
                default: false,
                actions: &["audio.outputs", "audio.set_output"],
                needs: Some(toolcrab_platform::Capability::OutputChoice),
                automatic_only: false,
            },
        ]
    }

    fn actions(&self, cx: &App) -> Vec<Action> {
        let Some(ui) = cx.try_global::<AudioUi>() else {
            return Vec::new();
        };
        let (output, input) = mutes(ui.0.read(cx));
        mute_actions(output, input)
    }

    /// As the mute buttons do: the commands would wait for the audio server on the UI thread.
    fn run_action(&self, command: Command, from: Presentation, done: Done, cx: &mut App) {
        let side = match command.name.as_str() {
            MUTE_ALL => AudioSide::Output,
            MIC_MUTE => AudioSide::Input,
            name => {
                debug_assert!(false, "{name} is no action");
                return done(false, cx);
            }
        };
        let Some(model) = cx.try_global::<AudioUi>().map(|ui| ui.0.clone()) else {
            return done(false, cx);
        };
        let toggle = |cx: &mut App| super::master::toggle_device_mute(&model, side, cx);
        let succeeded = host::run_from(from, &command.name, toggle, cx);
        done(succeeded, cx);
    }

    /// Only the mutes: no quick item shows by itself, and the model also changes with every app.
    fn observe_quick(&self, on_change: OnChange, cx: &mut App) -> Option<Subscription> {
        let model = cx.try_global::<AudioUi>()?.0.clone();
        let mut told = mutes(model.read(cx));
        Some(cx.observe(&model, move |model, cx| {
            let now = mutes(model.read(cx));
            if now != told {
                told = now;
                on_change(cx);
            }
        }))
    }

    fn build_quick(&self, ids: &[&str], _: &ShowSection, cx: &mut App) -> Vec<QuickItem> {
        let mut items = Vec::new();
        if asks_audio(ids) {
            let model = model(cx);
            items.extend(super::quick_items(model.clone(), cx));
            items.push(super::output_quick_item(model, cx));
        }
        items
    }

    fn widgets(&self) -> Vec<WidgetSpec> {
        vec![WidgetSpec {
            name: OUTPUT_WIDGET,
            title: "Output device",
            title_key: key!("widgets.title.output"),
            rank: 60,
            home_default: false,
            needs: None,
        }]
    }

    fn build_widget(
        &self,
        name: &str,
        show_section: &ShowSection,
        cx: &mut App,
    ) -> Option<AnyView> {
        (name == OUTPUT_WIDGET).then(|| super::output_widget(model(cx), show_section.clone(), cx))
    }

    fn settings(&self) -> Vec<toolcrab_core::setting::SettingSpec> {
        crate::settings()
    }

    fn settings_page(&self) -> Option<PageSpec> {
        Some(PageSpec {
            id: ID,
            label_key: key!("settings.pages.audio"),
            icon: Lucide::Volume2,
            rank: 40,
            groups: Rc::new(|settings, _| vec![audio_group(settings)]),
        })
    }

    fn live(&self, key: &str) -> Option<fn(&mut App)> {
        live(key)
    }
}

/// Whether the output and the input are muted; `None` without a mute control and for one that
/// could not be read.
fn mutes(model: &AudioModel) -> (Option<bool>, Option<bool>) {
    (model.output_muted, model.input_muted)
}

/// The mutes as toggles, on while muted; none for a device without a mute control (`None`).
///
/// Decision record: `docs/adr/0034-audio-mixer-layout.md`.
fn mute_actions(output_muted: Option<bool>, input_muted: Option<bool>) -> Vec<Action> {
    let output = output_muted.map(|muted| {
        let icon = if muted {
            Lucide::VolumeX
        } else {
            Lucide::Volume2
        };
        (MUTE_ALL, t!("audio.quick.output_mute.title"), icon, muted)
    });
    let input = input_muted.map(|muted| {
        let icon = if muted { Lucide::MicOff } else { Lucide::Mic };
        (MIC_MUTE, t!("audio.quick.mic_mute.title"), icon, muted)
    });
    [output, input]
        .into_iter()
        .flatten()
        .map(|(command, title, icon, muted)| Action {
            id: command.into(),
            title: title.into(),
            icon,
            toggle: Some(Toggle {
                on: muted,
                word: if muted {
                    t!("audio.quick.muted")
                } else {
                    t!("audio.quick.not_muted")
                }
                .into(),
            }),
            run: Run::Command(Command::new(command, json!({}))),
        })
        .collect()
}

/// Whether any of `ids` is an audio quick item (or the feature id itself).
fn asks_audio(ids: &[&str]) -> bool {
    ids.iter()
        .any(|id| id.split('.').next().unwrap_or(id) == ID)
}

fn live(key: &str) -> Option<fn(&mut App)> {
    match key {
        "sort" => Some(apply_sort_mode),
        "order" => Some(apply_mixer_order),
        "listen_mic" => Some(apply_listen_mic),
        "device_controls_open" => Some(apply_device_controls),
        "layout" => Some(apply_layout),
        "strip_selected" => Some(apply_strip_selected),
        "strip_scroll_to_panel" => Some(apply_strip_scroll_to_panel),
        "allow_call_apps" => Some(apply_allow_call_apps),
        "boost_above_100" => Some(apply_boost_above_100),
        "master_equalizer_on" => Some(apply_master_equalizer_on),
        _ => None,
    }
}

/// The sort mode the "active first" switch stores when set to `on`.
fn sort_for(on: bool) -> SortMode {
    if on {
        SortMode::ActiveFirst
    } else {
        SortMode::Fixed
    }
}

/// The volumes description: it asks to turn the module on only while it is off, as the reset
/// needs it running.
fn volumes_description(settings: &Settings) -> &'static str {
    if settings.feature_enabled(ID) {
        key!("settings.audio.volumes_description")
    } else {
        key!("settings.audio.volumes_description_off")
    }
}

fn render_reset_volumes(options: &RenderOptions, _: &mut Window, cx: &mut App) -> AnyElement {
    let running = host::is_running(cx, ID);
    let saved = cx.global::<AudioUi>().0.read(cx).handle().saved_count();
    capped(Button::new("reset-volumes"), options.layout())
        .debug_selector(|| "reset-volumes".into())
        .label(reset_label(saved))
        .small()
        .disabled(!running || saved == 0)
        .tooltip(toolcrab_ui::tooltip::text(t!(
            "settings.audio.reset_volumes_tooltip"
        )))
        .on_first_click(|_, window, cx| {
            cx.global::<AudioUi>().0.read(cx).handle().reset_volumes();
            window.refresh();
        })
        .into_any_element()
}

fn render_reset_order(options: &RenderOptions, _: &mut Window, cx: &mut App) -> AnyElement {
    let manual = !audio_settings(cx).order.is_empty();
    capped(Button::new("reset-mixer-order"), options.layout())
        .debug_selector(|| "reset-mixer-order".into())
        .label(t!("settings.audio.reset_order"))
        .small()
        .disabled(!manual)
        .on_first_click(|_, window, cx| {
            host::store("audio.order", json!([]), cx);
            window.refresh();
        })
        .into_any_element()
}

/// The strips' scroll switch is there only while the layout is strips.
fn audio_group(settings: &Settings) -> Group {
    let reset_field = Control::custom("reset-volumes", render_reset_volumes);
    let sort_field = Control::Switch {
        setting: "audio.sort",
        read: Rc::new(|cx| cx.global::<AudioUi>().0.read(cx).sort_mode() == SortMode::ActiveFirst),
        write: Rc::new(|on, _| json!(sort_for(on).as_config())),
    };
    let order_field = Control::custom("reset-mixer-order", render_reset_order);
    let layout_options = MixerLayout::ALL
        .into_iter()
        .map(|layout| {
            (
                SharedString::from(layout.as_config()),
                SharedString::from(layout_label(layout)),
            )
        })
        .collect();
    let layout_field = Control::words("audio.layout", layout_options, |cx| {
        SharedString::from(cx.global::<AudioUi>().0.read(cx).layout().as_config())
    });
    let saved = host::read_section::<AudioSettings>(settings, ID).0;
    let scroll_row = (saved.layout() == MixerLayout::Strips).then(|| {
        let field = Control::switch("audio.strip_scroll_to_panel", |cx| {
            audio_settings(cx).strip_scroll_to_panel
        });
        Row::new(Text::SettingLabel("audio.strip_scroll_to_panel"), field).description(Text::Key(
            key!("settings.audio.strip_scroll_to_panel_description"),
        ))
    });
    let listen_field = Control::switch("audio.listen_mic", |cx| {
        cx.global::<AudioUi>().0.read(cx).handle().mic_listening()
    });
    let calls_field = Control::switch("audio.allow_call_apps", |cx| {
        cx.global::<AudioUi>()
            .0
            .read(cx)
            .handle()
            .call_apps_allowed()
    });
    let boost_field = Control::switch("audio.boost_above_100", |cx| {
        cx.global::<AudioUi>().0.read(cx).handle().boost_allowed()
    });
    let master_field = Control::switch("audio.master_equalizer_on", |cx| {
        cx.global::<AudioUi>()
            .0
            .read(cx)
            .handle()
            .master_equalizer_on()
    });
    Group::new()
        .row(
            Row::new(Text::SettingLabel("audio.sort"), sort_field)
                .description(Text::Key(key!("settings.audio.sort_description"))),
        )
        .row(
            Row::new(Text::SettingLabel("audio.order"), order_field)
                .description(Text::Key(key!("settings.audio.order_description"))),
        )
        .row(
            Row::new(Text::SettingLabel("audio.layout"), layout_field)
                .description(Text::Key(key!("settings.audio.layout_description"))),
        )
        .rows(scroll_row)
        .row(
            Row::new(Text::SettingLabel("audio.listen_mic"), listen_field)
                .description(Text::Key(key!("settings.audio.listen_mic_description")))
                .needs(Some(toolcrab_platform::Capability::InputLevel)),
        )
        .row(
            Row::new(Text::SettingLabel("audio.allow_call_apps"), calls_field).description(
                Text::Key(key!("settings.audio.allow_call_apps_description")),
            ),
        )
        .row(
            Row::new(Text::SettingLabel("audio.boost_above_100"), boost_field)
                .description(Text::Key(key!(
                    "settings.audio.boost_above_100_description"
                )))
                .needs(Some(toolcrab_platform::Capability::DelayedBoost)),
        )
        .row(
            Row::new(
                Text::SettingLabel("audio.master_equalizer_on"),
                master_field,
            )
            .description(Text::Key(key!(
                "settings.audio.master_equalizer_on_description"
            )))
            .needs(Some(toolcrab_platform::Capability::AppEqualizer)),
        )
        .row(
            Row::new(Text::SettingLabel("audio.volumes"), reset_field)
                .description(Text::Key(volumes_description(settings))),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use toolcrab_core::{Feature, Settings};
    use toolcrab_ui::testing::check_actions;

    fn ui() -> Rc<dyn FeatureUi> {
        AudioFeature::default().ui()
    }

    #[gpui::test]
    fn a_change_of_a_mute_is_told_and_no_other_change(cx: &mut gpui::TestAppContext) {
        use std::cell::Cell;
        let told = Rc::new(Cell::new(0));
        let feature = AudioFeature::default();
        let (model, _watch) = cx.update(|cx| {
            let model = AudioModel::new(feature.audio_handle(), cx);
            cx.set_global(AudioUi(model.clone()));
            let count = told.clone();
            let on_change: OnChange = Rc::new(move |_| count.set(count.get() + 1));
            let watch = feature.ui().observe_quick(on_change, cx);
            (model, watch.expect("a signal"))
        });
        let change = |change: fn(&mut AudioModel)| {
            cx.update(|cx| {
                model.update(cx, |model, cx| {
                    change(model);
                    cx.notify();
                })
            });
            told.get()
        };
        assert_eq!(change(|_| {}), 0);
        assert_eq!(change(|model| model.input_muted = Some(true)), 1);
        assert_eq!(change(|_| {}), 1);
        assert_eq!(change(|model| model.output_muted = Some(false)), 2);
        assert_eq!(change(|model| model.input_muted = None), 3, "another input");
    }

    #[gpui::test]
    fn a_default_device_that_is_missing_or_not_known_leaves_the_rest_of_the_section(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::tests::{
            drained, give_mutes_and_desk, native_boost, plug_in_mic, saved_setup, scene,
        };
        use toolcrab_platform::{AudioSide, TapError};
        let file = r#"{"version":1,"apps":{}}"#;
        let setup = saved_setup("au-contract-defaults", file, native_boost());
        give_mutes_and_desk(&setup);
        let (setup, model) = super::super::tests::running_model_of(setup, true, true, cx);
        plug_in_mic(&setup);
        let shown = |output: Option<&str>| {
            setup.source.emit(scene(), output);
            drained(&setup);
            let rows = model.read_with(cx, |model, _| model.device_rows());
            let (outputs, output) = setup.handle.outputs();
            let (inputs, input) = setup.handle.inputs();
            assert_eq!((outputs.len(), inputs.len()), (2, 1), "still listed");
            assert_eq!(setup.handle.apps().len(), 4, "the apps stay");
            ((rows.speakers, output), (rows.mic, input))
        };
        let speakers = (true, Some("speakers".to_string()));
        let mic = (true, Some("mic".to_string()));
        let neutral = (false, None);
        let failed = || {
            let step = "find a default device";
            Some(TapError::Failed { step, status: -1 })
        };
        let (output, input) = (AudioSide::Output, AudioSide::Input);

        assert_eq!(shown(Some("speakers")), (speakers.clone(), mic.clone()));
        assert_eq!(shown(None), (neutral.clone(), mic.clone()), "none");
        setup.source.fail_lookup(output, failed());
        assert_eq!(shown(Some("speakers")), (neutral.clone(), mic.clone()));
        setup.source.fail_lookup(output, None);
        setup.source.fail_lookup(input, failed());
        assert_eq!(shown(Some("speakers")), (speakers.clone(), neutral));
        setup.source.fail_lookup(input, None);
        assert_eq!(shown(Some("speakers")), (speakers, mic), "it works again");
    }

    #[gpui::test]
    fn a_device_that_cannot_be_read_is_not_shown_as_none(cx: &mut gpui::TestAppContext) {
        use super::super::tests::{DEVICE_TEXTS, running_model_of};
        use super::super::{AudioSide, OutputWidget, master::device_picker};
        use crate::tests::{
            drained, give_default_input, give_mutes_and_desk, native_boost, plug_in_mic,
            saved_setup, scene,
        };
        use toolcrab_platform::TapError;

        struct Devices(gpui::Entity<AudioModel>, gpui::Entity<OutputWidget>);
        impl gpui::Render for Devices {
            fn render(&mut self, _: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
                gpui::div()
                    .size_full()
                    .child(device_picker(
                        &self.0,
                        "output",
                        AudioSide::Output,
                        true,
                        cx,
                    ))
                    .child(device_picker(&self.0, "input", AudioSide::Input, true, cx))
                    .child(self.1.clone())
            }
        }

        let file = r#"{"version":1,"apps":{}}"#;
        let setup = saved_setup("au-contract-unread", file, native_boost());
        give_mutes_and_desk(&setup);
        let (setup, model) = running_model_of(setup, true, true, cx);
        plug_in_mic(&setup);
        let mut shown = |output: Option<&str>, input: Option<&str>| {
            give_default_input(&setup, input);
            setup.source.emit(scene(), output);
            drained(&setup);
            DEVICE_TEXTS.take();
            let model = model.clone();
            let (_, cx) = cx.add_window_view(|_, cx| {
                let widget = cx.new(|cx| OutputWidget {
                    _model: cx.observe(&model, |_, _, cx| cx.notify()),
                    model: model.clone(),
                    show_section: Rc::new(|_, _, _| true),
                });
                Devices(model, widget)
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.update(|window, _| window.remove_window());
            let texts = DEVICE_TEXTS.take();
            ["output", "widget-output-device", "input"].map(|id| texts[id].clone())
        };
        let labels = |texts: &[(String, String); 3]| texts.clone().map(|(label, _)| label);
        let fine = shown(Some("speakers"), Some("mic"));
        assert_eq!(labels(&fine), ["Speakers", "Speakers", "Built-in Mic"]);
        let none = shown(None, None);
        assert_eq!(labels(&none), ["No output", "No output", "No input"]);

        let step = "find a default device";
        let failed = Some(TapError::Failed { step, status: -50 });
        let unread = |side: &str| {
            let text = |part| {
                let key = format!("audio.{side}.{part}");
                toolcrab_ui::i18n::text_in("en", &key, &[])
            };
            (text("unread"), text("unread_tooltip"))
        };
        assert_eq!(unread("output").0, "Output unknown");
        assert_eq!(unread("input").0, "Input unknown");
        setup.source.fail_lookup(AudioSide::Output, failed.clone());
        let [picker, widget, input] = shown(Some("speakers"), Some("mic"));
        assert_eq!([picker, widget], [unread("output"), unread("output")]);
        assert_eq!(input, fine[2], "the input was read");
        setup.source.fail_lookup(AudioSide::Output, None);
        setup.source.fail_lookup(AudioSide::Input, failed);
        let [picker, widget, input] = shown(Some("speakers"), Some("mic"));
        assert_eq!([picker, widget], [fine[0].clone(), fine[1].clone()]);
        assert_eq!(input, unread("input"));
        setup.source.fail_lookup(AudioSide::Input, None);
        assert_eq!(shown(Some("speakers"), Some("mic")), fine, "it works again");
    }

    #[gpui::test]
    fn a_mute_control_that_cannot_be_read_is_not_shown_as_missing(cx: &mut gpui::TestAppContext) {
        use super::super::tests::{MUTE_TOOLTIPS, running_model_of};
        use super::super::{AudioSide, MixerSection, QuickMuteButton};
        use crate::tests::{
            drained, give_mutes_and_desk, native_boost, plug_in_mic, saved_setup, scene,
        };
        use toolcrab_platform::TapError;

        struct Mutes(
            [gpui::Entity<QuickMuteButton>; 2],
            gpui::Entity<MixerSection>,
        );
        impl gpui::Render for Mutes {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                gpui::div()
                    .size_full()
                    .children(self.0.clone())
                    .child(self.1.clone())
            }
        }

        let file = r#"{"version":1,"apps":{}}"#;
        let setup = saved_setup("au-contract-mutes", file, native_boost());
        give_mutes_and_desk(&setup);
        let (setup, model) = running_model_of(setup, true, true, cx);
        plug_in_mic(&setup);
        let mut shown = || {
            setup.source.emit(scene(), Some("speakers"));
            drained(&setup);
            MUTE_TOOLTIPS.take();
            let model = model.clone();
            let (_, cx) = cx.add_window_view(|window, cx| {
                let quick = [AudioSide::Output, AudioSide::Input]
                    .map(|side| cx.new(|cx| QuickMuteButton::new(model.clone(), side, cx)));
                let section =
                    cx.new(|cx| MixerSection::new(model, 380.0, Presentation::Popover, window, cx));
                Mutes(quick, section)
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.update(|window, _| window.remove_window());
            let texts = MUTE_TOOLTIPS.take();
            let text = |id: &str| texts[id].clone();
            assert_eq!(text("master-speakers-mute"), text("quick-output-mute"));
            assert_eq!(text("master-mic-mute"), text("quick-mic-mute"));
            [text("quick-output-mute"), text("quick-mic-mute")]
        };
        let fine = ["Mute all sound", "Mute the microphone"];
        assert_eq!(shown(), fine);

        let step = "look up the device's mute control";
        let failed = Some(TapError::Failed { step, status: -50 });
        let unread = |device: &str| {
            format!(
                "Toolcrab could not read the mute control of this {device} device. The log says \
                 why."
            )
        };
        setup
            .source
            .fail_mute_lookup(AudioSide::Output, failed.clone());
        assert_eq!(shown(), [unread("output"), fine[1].to_string()]);
        setup.source.fail_mute_lookup(AudioSide::Output, None);
        setup.source.fail_mute_lookup(AudioSide::Input, failed);
        assert_eq!(shown(), [fine[0].to_string(), unread("input")]);
        setup.source.fail_mute_lookup(AudioSide::Input, None);
        assert_eq!(shown(), fine, "it works again");
    }

    #[test]
    fn the_sentence_of_an_unread_device_wraps_and_stays_whole_in_each_language() {
        use toolcrab_ui::{i18n, tooltip};
        for locale in i18n::available().iter().copied() {
            for key in [
                "audio.output.unread_tooltip",
                "audio.input.unread_tooltip",
                "audio.quick.unread_mute_control",
                "audio.quick.unread_mic_control",
            ] {
                let sentence = i18n::text_in(locale, key, &[]);
                let drawn = tooltip::text(&sentence);
                let whole = |text: &str| text.split_whitespace().collect::<String>();
                assert_eq!(whole(&drawn), whole(&sentence), "{locale} {key}");
                assert!(drawn.lines().count() > 1, "{locale} {key}");
            }
        }
    }

    struct Field(fn(&RenderOptions, &mut Window, &mut App) -> AnyElement);

    impl gpui::Render for Field {
        fn render(
            &mut self,
            window: &mut Window,
            cx: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            let control = (self.0)(&RenderOptions::new(), window, cx);
            gpui::div().size_full().child(control)
        }
    }

    #[gpui::test]
    fn the_resets_on_the_settings_page_take_the_first_click_only(cx: &mut gpui::TestAppContext) {
        use crate::tests::{drained, setup, started};
        use crate::ui::click_tests::click_at;
        use crate::ui::tests::MUSIC;

        #[derive(Default)]
        struct Stored(usize);
        impl Global for Stored {}

        let mut setup = setup("au-click-settings");
        cx.update(|cx| {
            gpui_component::init(cx);
            let model = AudioModel::new(setup.handle.clone(), cx);
            cx.set_global(AudioUi(model));
            cx.set_global(Stored::default());
            let mut settings = Settings::default();
            settings.set_key("audio", "order", vec![MUSIC]);
            cx.set_global(toolcrab_ui::testing::TestSettings(settings));
            cx.set_global(host::Host {
                store: |key, value, cx| {
                    assert_eq!((key, value), ("audio.order", json!([])));
                    cx.global_mut::<Stored>().0 += 1;
                },
                ..toolcrab_ui::testing::quiet_host()
            });
        });
        setup.handle.on_change(|| {});
        started(&mut setup);

        let (_, window) = cx.add_window_view(|_, _| Field(render_reset_volumes));
        for (click_count, saved) in [(2, 1), (3, 1), (1, 0), (2, 1), (3, 1), (1, 0)] {
            setup.handle.set_volume(MUSIC, 40).unwrap();
            drained(&setup);
            window.update(|window, cx| window.draw(cx).clear(cx));
            let at = window.debug_bounds("reset-volumes").unwrap().center();
            click_at(at, click_count, window);
            drained(&setup);
            assert_eq!(setup.handle.saved_count(), saved, "{click_count}");
        }

        let (_, window) = cx.add_window_view(|_, _| Field(render_reset_order));
        window.update(|window, cx| window.draw(cx).clear(cx));
        let at = window.debug_bounds("reset-mixer-order").unwrap().center();
        for (click_count, times) in [(2, 0), (3, 0), (1, 1), (2, 1), (3, 1), (1, 2)] {
            click_at(at, click_count, window);
            let stored = window.update(|_, cx| cx.global::<Stored>().0);
            assert_eq!(stored, times, "{click_count}");
        }
    }

    #[test]
    fn a_mute_is_an_action_only_where_the_device_has_a_mute_control() {
        let commands = AudioFeature::default().commands();
        for output in [None, Some(false), Some(true)] {
            for input in [None, Some(false), Some(true)] {
                let actions = mute_actions(output, input);
                check_actions(&actions, &commands);
                let toggle = |id: &str| {
                    actions
                        .iter()
                        .find(|action| action.id == id)
                        .and_then(|action| action.toggle.clone())
                };
                let shown = |muted: Option<bool>| {
                    muted.map(|on| Toggle {
                        on,
                        word: if on { "Muted" } else { "Not muted" }.into(),
                    })
                };
                assert_eq!(toggle("audio.mute_all"), shown(output));
                assert_eq!(toggle("audio.mic_mute"), shown(input));
                let offered = output.iter().count() + input.iter().count();
                assert_eq!(actions.len(), offered, "{output:?}, {input:?}");
            }
        }
    }

    #[test]
    fn reset_label_counts_the_saved_entries() {
        assert_eq!(reset_label(0), "Reset all (0)");
        assert_eq!(reset_label(1), "Reset all (1)");
        assert_eq!(reset_label(2), "Reset all (2)");
        assert_eq!(reset_label(5), "Reset all (5)");
        assert_eq!(reset_label(12), "Reset all (12)");
        assert_eq!(reset_label(21), "Reset all (21)");
        assert_eq!(reset_label(1000), "Reset all (1000)");
    }

    #[test]
    fn the_volumes_row_asks_to_turn_the_module_on_only_while_it_is_off() {
        let description = |enabled: Option<bool>| {
            let mut settings = Settings::default();
            if let Some(enabled) = enabled {
                settings.features.insert(ID.into(), enabled);
            }
            let groups = audio_group(&settings);
            let row = groups.rows.last().unwrap();
            assert_eq!(row.label, Text::SettingLabel("audio.volumes"));
            row.description.as_ref().unwrap().text()
        };
        let hint = "Turn on Per-app audio in Modules";
        for on in [None, Some(true)] {
            let text = description(on);
            assert_eq!(
                text, "Volumes you changed are remembered per app.",
                "{on:?}"
            );
        }
        let off = description(Some(false));
        assert!(off.starts_with("Volumes you changed are remembered per app. "));
        assert!(off.contains(hint), "{off}");
    }

    #[test]
    fn any_audio_id_asks_for_the_audio_items_and_nothing_else_does() {
        assert!(asks_audio(&[OUTPUT_MUTE_ID]));
        assert!(asks_audio(&["awake.keep", OUTPUT_ID]));
        assert!(asks_audio(&["audio"]), "the bare feature id is audio's");
        assert!(asks_audio(&["audio.unknown"]));
        assert!(!asks_audio(&[]));
        assert!(!asks_audio(&["awake.keep", "media", "timer"]));
        assert!(!asks_audio(&["audiobook.play", "xaudio", ""]));
    }

    #[test]
    fn only_sort_order_layout_selection_scroll_listening_controls_call_apps_boost_and_master_apply_live()
     {
        assert!(live("boost_above_100").is_some());
        assert!(live("master_equalizer_on").is_some());
        assert!(live("layout").is_some());
        assert!(live("strip_selected").is_some());
        assert!(live("strip_scroll_to_panel").is_some());
        assert!(live("sort").is_some());
        assert!(live("order").is_some());
        assert!(live("listen_mic").is_some());
        assert!(live("device_controls_open").is_some());
        assert!(live("allow_call_apps").is_some());
        for key in [
            "volumes",
            "",
            "Sort",
            "sort ",
            "order.x",
            "allow_call_apps ",
            "device_controls",
            "master_equalizer",
            "Layout",
            "strip",
        ] {
            assert!(live(key).is_none(), "{key:?}");
        }
    }

    thread_local! {
        static SAVES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    #[gpui::test]
    fn a_master_that_played_before_the_setting_is_kept_on_once(cx: &mut gpui::TestAppContext) {
        use toolcrab_ui::testing::{TestSettings, quiet_host};
        let dir = crate::tests::TempDir::new("au-master-kept-on");
        std::fs::write(
            dir.path().join("volumes.json"),
            r#"{"version":1,"apps":{},"master_equalizer":"rock"}"#,
        )
        .unwrap();
        let store = VolumeStore::new(dir.path().to_path_buf());
        let saving = || host::Host {
            update: |cx, change| {
                SAVES.set(SAVES.get() + 1);
                change(&mut cx.global_mut::<TestSettings>().0);
            },
            ..quiet_host()
        };
        cx.update(|cx| {
            cx.set_global(TestSettings(Settings::default()));
            cx.set_global(host::Host {
                loaded_at_start: |_| false,
                ..saving()
            });
            keep_playing_master(Some(&store), cx);
            assert_eq!(SAVES.get(), 0, "the unread file may hold the user's word");

            cx.set_global(saving());
            keep_playing_master(None, cx);
            assert_eq!(SAVES.get(), 0, "no place for the volumes");
            keep_playing_master(Some(&store), cx);
            assert!(audio_settings(cx).master_equalizer_on);
            assert_eq!(SAVES.get(), 1);
            keep_playing_master(Some(&store), cx);
            assert_eq!(SAVES.get(), 1, "the second start writes nothing");

            host::update(cx, |settings| {
                settings.set_key(ID, "master_equalizer_on", false)
            });
            keep_playing_master(Some(&store), cx);
            assert!(!audio_settings(cx).master_equalizer_on, "the user's off");
            assert_eq!(SAVES.get(), 2, "only the user's own save");
        });
    }

    #[test]
    fn quick_items_are_the_mutes_by_default_and_the_output_last() {
        let items = ui().quick_items();
        let ids: Vec<_> = items
            .iter()
            .map(|item| (item.id, item.rank, item.default))
            .collect();
        assert_eq!(
            ids,
            [
                ("audio.output_mute", 10, true),
                ("audio.mic_mute", 20, true),
                ("audio.output", 100, false)
            ]
        );
        assert!(items.iter().all(|item| item.id.starts_with("audio.")));
    }

    #[test]
    fn the_output_widget_is_the_only_one() {
        let widgets = ui().widgets();
        assert_eq!(widgets.len(), 1);
        assert_eq!(widgets[0].name, "output");
        assert_eq!(widgets[0].title, "Output device");
        assert_eq!(widgets[0].rank, 60);
        assert!(!widgets[0].home_default);
    }

    #[test]
    fn the_page_lists_sort_order_layout_scroll_listening_call_apps_boost_master_then_volumes() {
        let page = ui().settings_page().unwrap();
        assert_eq!(
            (page.id, page.rank, page.icon),
            ("audio", 40, Lucide::Volume2)
        );
        let groups = (page.groups)(&Settings::default(), &toolcrab_platform::Capabilities::ALL);
        assert_eq!(groups.len(), 1);
        let rows: Vec<_> = groups[0].rows.iter().map(|row| row.label.clone()).collect();
        assert_eq!(
            rows,
            [
                Text::SettingLabel("audio.sort"),
                Text::SettingLabel("audio.order"),
                Text::SettingLabel("audio.layout"),
                Text::SettingLabel("audio.strip_scroll_to_panel"),
                Text::SettingLabel("audio.listen_mic"),
                Text::SettingLabel("audio.allow_call_apps"),
                Text::SettingLabel("audio.boost_above_100"),
                Text::SettingLabel("audio.master_equalizer_on"),
                Text::SettingLabel("audio.volumes"),
            ]
        );
        let boost = &groups[0].rows[6];
        assert_eq!(
            boost.needs,
            Some(toolcrab_platform::Capability::DelayedBoost),
            "only where the boost needs the switch"
        );
        assert_eq!(
            groups[0].rows[7].needs,
            Some(toolcrab_platform::Capability::AppEqualizer),
            "hidden where there is no app equalizer"
        );
        assert!(
            groups[0]
                .rows
                .iter()
                .all(|row| row.description.is_some() && !row.vertical)
        );
        assert!(matches!(
            groups[0].rows[0].control,
            Control::Switch {
                setting: "audio.sort",
                ..
            }
        ));
    }

    #[test]
    fn the_strip_scroll_switch_follows_the_layout_dropdown_only_in_strips() {
        let page = ui().settings_page().unwrap();
        let labels = |layout: Option<&str>| {
            let mut settings = Settings::default();
            if let Some(layout) = layout {
                settings.set_key(ID, "layout", layout);
            }
            let groups = (page.groups)(&settings, &toolcrab_platform::Capabilities::ALL);
            groups[0]
                .rows
                .iter()
                .map(|row| row.label.clone())
                .collect::<Vec<_>>()
        };
        let scroll = Text::SettingLabel("audio.strip_scroll_to_panel");
        let rows = labels(Some("rows"));
        assert!(!rows.contains(&scroll), "hidden in rows");
        for layout in [None, Some("strips"), Some("sideways")] {
            let strips = labels(layout);
            let at = strips
                .iter()
                .position(|label| *label == Text::SettingLabel("audio.layout"))
                .unwrap();
            assert_eq!(
                strips[at + 1],
                scroll,
                "{layout:?}: right after the layout dropdown"
            );
            assert_eq!(strips.len(), rows.len() + 1, "{layout:?}");
        }
    }

    #[test]
    fn the_layout_dropdown_offers_rows_then_strips_by_their_config_words() {
        let page = ui().settings_page().unwrap();
        let groups = (page.groups)(&Settings::default(), &toolcrab_platform::Capabilities::ALL);
        let Control::Dropdown {
            setting, options, ..
        } = &groups[0].rows[2].control
        else {
            panic!("the layout row is a dropdown");
        };
        assert_eq!(*setting, "audio.layout");
        let options: Vec<_> = options
            .iter()
            .map(|(value, label)| (value.to_string(), label.to_string()))
            .collect();
        assert_eq!(
            options,
            [
                ("rows".to_string(), "Rows".to_string()),
                ("strips".to_string(), "Strips".to_string())
            ]
        );
        for (value, _) in &options {
            assert_eq!(MixerLayout::from_config(value).as_config(), value);
        }
    }

    #[test]
    fn the_sort_switch_stores_the_config_word_that_reads_back() {
        assert_eq!(sort_for(true).as_config(), "active_first");
        assert_eq!(sort_for(false).as_config(), "fixed");
        for on in [true, false] {
            assert_eq!(
                SortMode::from_config(sort_for(on).as_config()),
                sort_for(on)
            );
        }
    }
}
