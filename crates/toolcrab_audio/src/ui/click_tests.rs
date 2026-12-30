//! Which clicks of a row the controls of the mixer take, by clicks on the drawn controls.
//!
//! Decision record: `docs/adr/0141-every-click-handler-says-first-or-each.md`.

use std::cell::Cell;

use gpui::{Pixels, Point, TestAppContext, VisualTestContext, point};
use toolcrab_platform::equalizer::BANDS;

use super::tests::{MUSIC, running_model, running_model_of};
use super::*;
use crate::tests::{
    Setup, drained, give_mutes_and_desk, give_output_balance, native_boost, plug_in_mic,
    saved_setup, started, wait_until, with_players,
};

const BROWSER: &str = "com.example.Browser";
const FILE: &str = r#"{"version":1,"apps":{},"master_equalizer":"rock"}"#;

/// The press number `click_count` of a row of clicks at `position`, and its release.
pub(super) fn click_at(position: Point<Pixels>, click_count: usize, cx: &mut VisualTestContext) {
    cx.simulate_event(gpui::MouseDownEvent {
        button: MouseButton::Left,
        position,
        click_count,
        ..Default::default()
    });
    cx.simulate_event(gpui::MouseUpEvent {
        button: MouseButton::Left,
        position,
        click_count,
        ..Default::default()
    });
    cx.run_until_parked();
}

fn draw(cx: &mut VisualTestContext) {
    for _ in 0..2 {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }
}

fn place(id: &str, cx: &mut VisualTestContext) -> Point<Pixels> {
    let id: &'static str = id.to_string().leak();
    cx.debug_bounds(id).expect(id).center()
}

/// A mixer with all its controls.
struct Mixer<'a> {
    setup: Setup,
    model: Entity<AudioModel>,
    section: Entity<MixerSection>,
    cx: &'a mut VisualTestContext,
}

impl Mixer<'_> {
    fn new<'a>(name: &str, layout: MixerLayout, cx: &'a mut TestAppContext) -> Mixer<'a> {
        let setup = saved_setup(name, FILE, native_boost());
        give_mutes_and_desk(&setup);
        let (setup, model) = running_model_of(setup, true, true, cx);
        plug_in_mic(&setup);
        give_output_balance(&setup, 30);
        setup.handle.set_volume(MUSIC, 40).unwrap();
        setup.handle.set_balance(MUSIC, 30).unwrap();
        Self::of(setup, model, layout, cx)
    }

    fn of(
        setup: Setup,
        model: Entity<AudioModel>,
        layout: MixerLayout,
        cx: &mut TestAppContext,
    ) -> Mixer<'_> {
        cx.update(super::init);
        model.update(cx, |model, _| model.layout = layout);
        let shown = model.clone();
        let (section, cx) = cx.add_window_view(|window, cx| {
            MixerSection::new(shown, 800.0, Presentation::Window, window, cx)
        });
        cx.simulate_resize(gpui::size(px(800.0), px(1400.0)));
        let mut mixer = Mixer {
            setup,
            model,
            section,
            cx,
        };
        mixer.state();
        mixer
    }

    /// Everything the controls change, once the service is done.
    fn state(&mut self) -> String {
        drained(&self.setup);
        self.model.update(self.cx, |model, cx| {
            model.refresh(cx);
            cx.notify();
        });
        draw(self.cx);
        let selected = (self.section).read_with(self.cx, |section, _| section.selected.clone());
        self.model.read_with(self.cx, |model, _| {
            let apps = model.apps.iter().map(|app| {
                let equalizer = (&app.equalizer_own, app.equalizer_bands);
                let mode = model.eq_mode(&EqTarget::App(row_key(app)));
                (
                    &app.name,
                    app.volume,
                    app.muted,
                    app.balance,
                    equalizer,
                    mode,
                )
            });
            let view = (
                &model.extra_open,
                model.sort,
                &model.strip_selected,
                selected,
            );
            let devices = (model.output_muted, model.input_muted, model.output_balance);
            let handle = &model.handle;
            let switches = (handle.device_controls_open(), handle.mic_listening());
            format!(
                "{view:?} {devices:?} {switches:?} {:?}",
                apps.collect::<Vec<_>>()
            )
        })
    }

    fn click(&mut self, at: Point<Pixels>, click_count: usize) -> String {
        click_at(at, click_count, self.cx);
        self.state()
    }
}

/// Whether a second click of its own takes the first one back.
#[derive(Clone, Copy, PartialEq)]
enum Acts {
    Once,
    Toggles,
}

/// Clicks `id` as a double and a triple click on it and as the end of a row begun elsewhere.
fn takes_the_first_click_only(mixer: &mut Mixer, id: &str, acts: Acts) {
    let at = place(id, mixer.cx);
    let before = mixer.state();
    for click_count in [2, 3] {
        assert_eq!(
            mixer.click(at, click_count),
            before,
            "{id}: a row begun elsewhere, {click_count}"
        );
    }
    let after = mixer.click(at, 1);
    assert_ne!(after, before, "{id}: the first click");
    for click_count in [2, 3] {
        assert_eq!(mixer.click(at, click_count), after, "{id}: {click_count}");
    }
    if acts == Acts::Toggles {
        assert_eq!(mixer.click(at, 1), before, "{id}: a new row");
    }
}

/// `id`, what [`Acts`], and the row open and the strip selected before the click.
type Case = (&'static str, Acts, Option<ExtraRow>, Option<&'static str>);

fn each_takes_the_first_click_only(layout: MixerLayout, cases: Vec<Case>, cx: &mut TestAppContext) {
    for (at, (id, acts, open, strip)) in cases.into_iter().enumerate() {
        let mut mixer = Mixer::new(&format!("au-click-{layout:?}-{at}"), layout, cx);
        mixer.model.update(mixer.cx, |model, cx| {
            model.extra_open = open;
            model.set_strip_selected(strip.map(str::to_string), cx);
        });
        if !id.starts_with("handle-") {
            (mixer.section).update(mixer.cx, |section, _| section.selected = Some(MUSIC.into()));
        }
        draw(mixer.cx);
        takes_the_first_click_only(&mut mixer, id, acts);
        mixer.cx.update(|window, _| window.remove_window());
    }
}

#[gpui::test]
fn each_control_of_the_rows_takes_the_first_click_only(cx: &mut TestAppContext) {
    use Acts::{Once, Toggles};
    let equalizer = Some(ExtraRow::App(MUSIC.into(), AppExtra::Equalizer));
    let balance = Some(ExtraRow::App(MUSIC.into(), AppExtra::Balance));
    let cases = vec![
        ("mixer-device-controls", Toggles, None, None),
        ("mixer-balance", Toggles, None, None),
        ("mixer-sort", Toggles, None, None),
        ("master-speakers-mute", Toggles, None, None),
        ("master-mic-mute", Toggles, None, None),
        ("master-listen", Toggles, None, None),
        ("master-equalizer", Toggles, None, None),
        ("mute-com.apple.Music", Toggles, None, None),
        ("balance-com.apple.Music", Toggles, None, None),
        ("equalizer-com.apple.Music", Toggles, None, None),
        ("reset-com.apple.Music", Once, None, None),
        ("handle-com.apple.Music", Once, None, None),
        (
            "mixer-balance-reset",
            Once,
            Some(ExtraRow::DeviceBalance),
            None,
        ),
        ("app-balance-reset", Once, balance, None),
        ("eq-mode-points", Once, equalizer.clone(), None),
        ("eq-chip-pop", Once, equalizer.clone(), None),
        ("eq-open-master", Once, equalizer, None),
    ];
    each_takes_the_first_click_only(MixerLayout::Rows, cases, cx);
}

#[gpui::test]
fn each_control_of_the_strips_takes_the_first_click_only(cx: &mut TestAppContext) {
    use Acts::{Once, Toggles};
    let cases = vec![
        ("strip-name-com.apple.Music", Toggles, None, None),
        ("strip-select-com.apple.Music", Toggles, None, None),
        ("strip-panel-reset", Once, None, Some(MUSIC)),
        ("strip-panel-app-balance-reset", Once, None, Some(MUSIC)),
    ];
    each_takes_the_first_click_only(MixerLayout::Strips, cases, cx);
}

#[gpui::test]
fn the_equalizers_reset_takes_the_first_click_only(cx: &mut TestAppContext) {
    let mut mixer = Mixer::new("au-click-eq-reset", MixerLayout::Rows, cx);
    let handle = &mixer.setup.handle;
    handle.set_equalizer_bands(MUSIC, &[3; BANDS]).unwrap();
    mixer.model.update(mixer.cx, |model, _| {
        model.extra_open = Some(ExtraRow::App(MUSIC.into(), AppExtra::Equalizer));
    });
    mixer.state();
    takes_the_first_click_only(&mut mixer, "eq-reset", Acts::Once);
}

#[gpui::test]
fn a_double_click_on_pause_sends_one_command(cx: &mut TestAppContext) {
    let (mut setup, players) = with_players("au-click-play");
    let model = cx.update(|cx| {
        gpui_component::init(cx);
        AudioModel::new(setup.handle.clone(), cx)
    });
    setup.handle.on_change(|| {});
    started(&mut setup);
    let handle = setup.handle.clone();
    wait_until("the browser's player", || {
        handle.apps().iter().any(|app| app.playback.is_some())
    });
    let mut mixer = Mixer::of(setup, model, MixerLayout::Rows, cx);
    let at = place(&format!("play-{BROWSER}"), mixer.cx);
    for (click_count, sent) in [(2, 0), (3, 0), (1, 1), (2, 1), (3, 1)] {
        mixer.click(at, click_count);
        if sent > 0 {
            wait_until("the command", || players.commands() >= sent);
        }
        assert_eq!(players.commands(), sent, "{click_count}");
    }
}

#[gpui::test]
fn a_line_of_a_device_menu_takes_no_later_click_of_a_row(cx: &mut TestAppContext) {
    let mut mixer = Mixer::new("au-click-menu", MixerLayout::Rows, cx);
    let button = place("device-com.apple.Music", mixer.cx);
    let output = |mixer: &mut Mixer| {
        mixer.state();
        let app = crate::tests::music(&mixer.setup);
        app.output.map(|output| output.uid)
    };
    let line = (1..60)
        .map(|step| point(button.x, button.y + px(5.0 * step as f32)))
        .find(|at| {
            mixer.click(button, 1);
            mixer.click(*at, 1);
            let chosen = output(&mut mixer).is_some();
            if !chosen {
                mixer.cx.simulate_keystrokes("escape");
                mixer.state();
            }
            chosen
        })
        .expect("a line that chooses a device");
    mixer.setup.handle.set_app_output(MUSIC, None).unwrap();
    assert_eq!(output(&mut mixer), None);
    mixer.click(button, 1);
    mixer.click(line, 2);
    assert_eq!(output(&mut mixer), None, "a row begun elsewhere");
    mixer.click(button, 1);
    mixer.click(line, 1);
    assert!(output(&mut mixer).is_some(), "a click of its own");
    mixer.setup.handle.set_app_output(MUSIC, None).unwrap();
    assert_eq!(output(&mut mixer), None);
    for click_count in [1, 2] {
        mixer.click(button, click_count);
    }
    mixer.click(line, 1);
    assert!(
        output(&mut mixer).is_some(),
        "a double click on the button leaves the menu open"
    );
}

#[gpui::test]
fn the_quick_mutes_take_the_first_click_only(cx: &mut TestAppContext) {
    let setup = saved_setup("au-click-quick", FILE, native_boost());
    give_mutes_and_desk(&setup);
    let (setup, model) = running_model_of(setup, true, true, cx);
    plug_in_mic(&setup);
    let muted = |setup: &Setup| (setup.handle.output_muted(), setup.handle.input_muted());
    for (side, id) in [
        (AudioSide::Output, "quick-output-mute"),
        (AudioSide::Input, "quick-mic-mute"),
    ] {
        model.update(cx, |model, cx| model.refresh(cx));
        let shown = model.clone();
        let (_, cx) = cx.add_window_view(|_, cx| QuickMuteButton::new(shown, side, cx));
        draw(cx);
        let at = place(id, cx);
        for (click_count, on) in [(2, false), (1, true), (2, true), (3, true), (1, false)] {
            click_at(at, click_count, cx);
            drained(&setup);
            let wanted = match side {
                AudioSide::Output => (Some(on), Some(false)),
                AudioSide::Input => (Some(false), Some(on)),
            };
            assert_eq!(muted(&setup), wanted, "{id}: {click_count}");
            draw(cx);
        }
        cx.update(|window, _| window.remove_window());
    }
}

#[gpui::test]
fn the_output_widget_opens_the_mixer_once(cx: &mut TestAppContext) {
    let (_setup, model) = running_model("au-click-widget", FILE, true, true, cx);
    let opened = Rc::new(Cell::new(0));
    let count = opened.clone();
    let (_, cx) = cx.add_window_view(|_, cx| OutputWidget {
        _model: cx.observe(&model, |_, _, cx| cx.notify()),
        model,
        show_section: Rc::new(move |section, _, _| {
            assert_eq!(section, "audio");
            count.set(count.get() + 1);
            true
        }),
    });
    draw(cx);
    counts_the_first_click_only("widget-output-device", &opened, cx);
}

#[gpui::test]
fn the_notice_opens_the_settings_once(cx: &mut TestAppContext) {
    struct Shown(Rc<Cell<usize>>);

    impl Render for Shown {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let count = self.0.clone();
            let notice = Notice {
                id: "open",
                text: "Off".into(),
                open: "Open".into(),
                open_tooltip: "Opens".into(),
                ask: Rc::new(move |_| count.set(count.get() + 1)),
            };
            div().size_full().child(render_notice(notice, cx))
        }
    }

    cx.update(gpui_component::init);
    let opened = Rc::new(Cell::new(0));
    let count = opened.clone();
    let (_, cx) = cx.add_window_view(|_, _| Shown(count));
    draw(cx);
    counts_the_first_click_only("open", &opened, cx);
}

/// Clicks `id`, whose handler counts in `count`.
pub(super) fn counts_the_first_click_only(
    id: &str,
    count: &Cell<usize>,
    cx: &mut VisualTestContext,
) {
    let at = place(id, cx);
    for (click_count, times) in [(2, 0), (3, 0), (1, 1), (2, 1), (3, 1), (1, 2)] {
        click_at(at, click_count, cx);
        assert_eq!(count.get(), times, "{id}: {click_count}");
        draw(cx);
    }
}
