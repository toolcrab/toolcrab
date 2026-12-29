//! The switch `Sliders | Points` and the graph of the equalizer on screen: the open row's, or in
//! strips the panel's ([`eq_mode`] decides what they do).

use std::time::Instant;

use gpui::prelude::*;
use gpui::{Context, Entity, Role, SharedString, Subscription, Window, px};
use gpui_component::button::{Button, ButtonGroup, ButtonVariants};
use gpui_component::{Selectable, Sizable, h_flex};
use toolcrab_ui::clicks::OnFirstClick;
use toolcrab_ui::t;

use super::eq_mode::{self, EqMode, EqStep, EqView};
use super::graph_view::{GraphEvent, GraphView};
use super::logic::{self, BALANCE_ROW_HEIGHT, EqChip, EqTarget, is_listed, row_key};
use super::{AudioModel, EqChange, MixerSection};
use crate::service::{AudioApp, EqChoice, EqPoints};

/// The graph on screen; another target gets a new one.
pub(super) struct EqGraph {
    target: EqTarget,
    pub(super) view: Entity<GraphView>,
    /// What the graph set last, and when (see [`eq_mode::takes_over`]).
    sent: Option<(EqPoints, Instant)>,
    /// Whether it was last shown in strips.
    strips: bool,
    _events: Subscription,
}

impl AudioModel {
    /// The mode `target`'s equalizer row shows; `None` where it has no equalizer.
    pub(super) fn eq_mode(&self, target: &EqTarget) -> Option<EqMode> {
        let shown = self.equalizer_shown(target)?;
        Some(eq_mode::mode_shown(&shown, self.eq_view(target).asked))
    }

    fn eq_view(&self, target: &EqTarget) -> EqView {
        self.eq_views.get(target).copied().unwrap_or_default()
    }

    /// The name of `target`'s equalizer block; `None` for an app that has no row.
    pub(super) fn equalizer_name(&self, target: &EqTarget) -> Option<String> {
        match target {
            EqTarget::Master => Some(logic::master_equalizer_name()),
            EqTarget::App(key) => self.eq_app(key).map(logic::app_equalizer_name),
        }
    }

    /// The points stored as `target`'s own, playing or not.
    fn kept_points(&self, target: &EqTarget) -> EqPoints {
        match target {
            EqTarget::Master => self.master_equalizer.points,
            EqTarget::App(key) => self
                .eq_app(key)
                .and_then(AudioApp::key)
                .map(|id| self.handle.kept_equalizer_points(&id))
                .unwrap_or_default(),
        }
    }

    /// What an app that follows the master plays: flat while the master is off.
    fn master_choice_played(&self) -> EqChoice {
        if self.handle.master_equalizer_on() {
            self.master_equalizer.choice
        } else {
            EqChoice::default()
        }
    }

    /// Starting a tap for `target` failed, so its earlier equalizer is back.
    fn eq_failed(&self, target: &EqTarget) -> bool {
        match target {
            EqTarget::Master => false,
            EqTarget::App(key) => self.eq_app(key).is_some_and(|app| app.tap_error.is_some()),
        }
    }

    /// The listed app whose row has `key`.
    pub(super) fn eq_app(&self, key: &str) -> Option<&AudioApp> {
        self.apps
            .iter()
            .find(|app| is_listed(app) && row_key(app) == key)
    }
}

impl MixerSection {
    /// Gives the graph on screen the curve of its target, makes it for a target that has none
    /// yet, and drops it when no row shows one. Between rows and strips the graph moves away from
    /// under the mouse, so that ends a drag.
    pub(super) fn sync_eq_graph(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let strips = self.strips(cx);
        let model = self.model.read(cx);
        let target = self
            .eq_target(cx)
            .filter(|target| model.eq_mode(target) == Some(EqMode::Points));
        let shown = target.and_then(|target| Some((model.equalizer_shown(&target)?, target)));
        let Some((shown, target)) = shown else {
            self.eq_graph = None;
            return;
        };
        let failed = model.eq_failed(&target);
        let points = eq_mode::graph_points(&shown);
        if let Some(graph) = self
            .eq_graph
            .as_mut()
            .filter(|graph| graph.target == target)
        {
            let sent = graph.sent.map(|(points, at)| (points, at.elapsed()));
            if eq_mode::takes_over(points, sent, failed) {
                let curve = points.curve();
                graph.view.update(cx, |view, cx| view.set_curve(curve, cx));
            }
            if std::mem::replace(&mut graph.strips, strips) != strips {
                graph.view.update(cx, |view, cx| view.release(cx));
            }
            return;
        }
        let view = cx.new(|cx| GraphView::new(points.curve(), window, cx));
        self.eq_graph = Some(EqGraph {
            target,
            _events: cx.subscribe(&view, Self::on_eq_graph),
            view,
            sent: None,
            strips,
        });
    }

    fn on_eq_graph(&mut self, view: Entity<GraphView>, event: &GraphEvent, cx: &mut Context<Self>) {
        let (GraphEvent::Dragged(curve) | GraphEvent::DragEnded(curve)) = event else {
            return;
        };
        let points = EqPoints::from_curve(curve);
        let Some(graph) = self.eq_graph.as_mut().filter(|graph| graph.view == view) else {
            return;
        };
        graph.sent = Some((points, Instant::now()));
        let target = graph.target.clone();
        self.change_equalizer(&target, EqChange::Points(points), cx);
    }

    /// The next state read from the service shows in the graph, whatever it is.
    pub(super) fn forget_sent_points(&mut self) {
        if let Some(graph) = &mut self.eq_graph {
            graph.sent = None;
        }
    }

    fn switch_eq_mode(&mut self, target: &EqTarget, to: EqMode, cx: &mut Context<Self>) {
        let model = self.model.read(cx);
        let Some(shown) = model.equalizer_shown(target) else {
            return;
        };
        let view = model.eq_view(target);
        if eq_mode::mode_shown(&shown, view.asked) == to {
            return;
        }
        let kept = model.kept_points(target);
        let master = model.master_choice_played();
        let before = view.sliders.and_then(|chip| chip.current(&model.presets));
        let step = eq_mode::switch_step(to, &shown, kept, before, master);
        let sliders = match to {
            EqMode::Points => Some(shown.picked()),
            EqMode::Sliders => view.sliders,
        };
        let view = EqView {
            asked: to,
            sliders,
            ..view
        };
        self.remember_eq_view(target, view, cx);
        self.take_eq_step(target, step, cx);
    }

    /// `chip` in `target`'s row was pressed ([`eq_mode::chip_step`]).
    pub(super) fn pick_eq_chip(&mut self, target: &EqTarget, chip: EqChip, cx: &mut Context<Self>) {
        let model = self.model.read(cx);
        let Some(shown) = model.equalizer_shown(target) else {
            return;
        };
        let view = model.eq_view(target);
        let step = eq_mode::chip_step(chip, view.asked, &shown, model.kept_points(target));
        let view = eq_mode::view_after_pick(chip, &shown, view);
        self.remember_eq_view(target, view, cx);
        self.take_eq_step(target, step, cx);
    }

    /// "Reset" in `target`'s row: every band to 0 dB, or no points while it shows the graph.
    ///
    /// Decision record: `docs/adr/0035-audio-presets-in-the-mixer.md`.
    pub(super) fn reset_equalizer(
        &mut self,
        target: &EqTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let graph = self
            .eq_graph
            .as_ref()
            .filter(|graph| graph.target == *target);
        match graph {
            Some(graph) => graph
                .view
                .clone()
                .update(cx, |view, cx| view.clear(window, cx)),
            None => self.change_equalizer(target, EqChange::Reset, cx),
        }
    }

    fn remember_eq_view(&mut self, target: &EqTarget, view: EqView, cx: &mut Context<Self>) {
        self.model.update(cx, |model, cx| {
            model.eq_views.insert(target.clone(), view);
            cx.notify();
        });
    }

    fn take_eq_step(&mut self, target: &EqTarget, step: EqStep, cx: &mut Context<Self>) {
        match step {
            EqStep::Stay => {}
            EqStep::Pick(chip) => self.change_equalizer(target, EqChange::Pick(chip), cx),
            EqStep::SetPoints(points) => {
                self.change_equalizer(target, EqChange::Points(points), cx)
            }
        }
    }

    /// The switch of `target`'s row, showing `mode`, on its own line at the row's right edge.
    pub(super) fn render_eq_switch(
        &self,
        target: &EqTarget,
        mode: EqMode,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let buttons = EqMode::ALL.map(|to| {
            let (entity, target) = (cx.entity(), target.clone());
            let on = to == mode;
            let id = format!("eq-mode-{}", to.id());
            let selector = id.clone();
            let button = Button::new(SharedString::from(id))
                .debug_selector(move || selector)
                .label(to.label())
                .selected(on)
                .toggled(on)
                .on_first_click(move |_, _, cx| {
                    entity.update(cx, |this, cx| this.switch_eq_mode(&target, to, cx))
                });
            if on {
                button.primary()
            } else {
                button.outline()
            }
        });
        h_flex()
            .id("eq-mode")
            .role(Role::Group)
            .aria_label(t!("audio.equalizer.mode"))
            .h(px(BALANCE_ROW_HEIGHT))
            .justify_end()
            .child(
                ButtonGroup::new("eq-mode-buttons")
                    .xsmall()
                    .children(buttons),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gpui::{
        KeyUpEvent, Keystroke, Modifiers, MouseButton, TestAppContext, VisualTestContext, div,
        point,
    };
    use serde_json::{Value, json};
    use toolcrab_platform::TapError;
    use toolcrab_platform::equalizer::{BANDS, BandKind, EqCurve, EqGains, EqPreset};
    use toolcrab_ui::{Presentation, tokens};

    use super::*;
    use crate::MixerLayout;
    use crate::service::points::tests::points;
    use crate::tests::{
        Setup, drained, music, native_boost, no_save_due, saved_file, saved_setup, scene, setup,
        started, wait_until,
    };
    use crate::ui::FOCUS_GUARD;
    use crate::ui::click_tests::click_at;
    use crate::ui::graph::{self, GRAPH_BODY_HEIGHT, Plot};
    use crate::ui::logic::{AppExtra, ExtraRow, app_eq_cells, master_eq_cells};
    use crate::ui::processing::LINE_HEIGHT;

    const MUSIC: &str = "com.apple.Music";
    const WIDE: f32 = 560.0;
    const NARROW: f32 = 332.0;
    const TO_POINTS: &str = "eq-mode-points";
    const TO_SLIDERS: &str = "eq-mode-sliders";

    struct Page {
        section: Entity<MixerSection>,
        width: f32,
        height: f32,
        /// The empty places above and to the left of the mixer.
        above: f32,
        left: f32,
        /// A control beside the mixer.
        beside: gpui::FocusHandle,
        /// How often the page heard Escape, as the popover round a mixer does.
        escapes: usize,
    }

    gpui::actions!(eq_row_tests, [Escape]);

    impl Render for Page {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .key_context("Page")
                .on_action(cx.listener(|page, _: &Escape, _, _| page.escapes += 1))
                .child(div().absolute().size_0().track_focus(&self.beside))
                .w(px(self.left + self.width))
                .h(px(self.above + self.height))
                .pt(px(self.above))
                .pl(px(self.left))
                .child(self.section.clone())
        }
    }

    /// The mixer of the fake apps in a window, with Music's equalizer row open.
    struct Shown<'a> {
        page: Entity<Page>,
        setup: Setup,
        model: Entity<AudioModel>,
        section: Entity<MixerSection>,
        cx: &'a mut VisualTestContext,
    }

    fn row_of(app: &str) -> ExtraRow {
        ExtraRow::App(app.into(), AppExtra::Equalizer)
    }

    impl Shown<'_> {
        fn new<'a>(name: &str, width: f32, cx: &'a mut TestAppContext) -> Shown<'a> {
            Self::of(setup(name), width, cx)
        }

        fn of(mut setup: Setup, width: f32, cx: &mut TestAppContext) -> Shown<'_> {
            cx.update(|cx| {
                gpui_component::init(cx);
                crate::ui::init(cx);
                cx.bind_keys([gpui::KeyBinding::new("escape", Escape, Some("Page"))]);
                cx.set_global(toolcrab_ui::testing::quiet_host());
            });
            let model = cx.update(|cx| AudioModel::new(setup.handle.clone(), cx));
            // The service tells on its own thread; here the model is read by hand.
            setup.handle.on_change(|| {});
            started(&mut setup);
            model.update(cx, |model, cx| {
                // Known already, so no icon is asked of the system.
                let keys = setup.handle.apps().into_iter().filter_map(|app| app.key());
                model.icons = keys.map(|key| (key, None)).collect();
                model.layout = MixerLayout::Rows;
                model.extra_open = Some(row_of(MUSIC));
                model.refresh(cx);
            });
            let shown = model.clone();
            let (page, cx) = cx.add_window_view(|window, cx| {
                let at = Presentation::Window;
                let section = cx.new(|cx| MixerSection::new(shown, width, at, window, cx));
                Page {
                    section,
                    width,
                    height: 1000.0,
                    above: 0.0,
                    left: 0.0,
                    beside: cx.focus_handle(),
                    escapes: 0,
                }
            });
            let section = page.read_with(cx, |page, _| page.section.clone());
            let mut shown = Shown {
                page,
                setup,
                model,
                section,
                cx,
            };
            shown.sync();
            shown
        }

        /// Reads the service and draws.
        fn sync(&mut self) {
            self.model.update(self.cx, |model, cx| model.refresh(cx));
            self.draw();
        }

        fn draw(&mut self) {
            self.cx.run_until_parked();
            self.cx.update(|window, cx| window.draw(cx).clear(cx));
        }

        fn drawn(&mut self, id: &'static str) -> bool {
            self.cx.debug_bounds(id).is_some()
        }

        fn click(&mut self, id: &'static str) {
            let bounds = self.cx.debug_bounds(id).expect(id);
            self.cx.simulate_click(bounds.center(), Modifiers::none());
            self.draw();
        }

        /// The curve of the graph on screen.
        fn graph(&mut self) -> Option<EqCurve> {
            self.section.read_with(self.cx, |section, cx| {
                let graph = section.eq_graph.as_ref()?;
                Some(*graph.view.read(cx).curve())
            })
        }

        /// The values of the band sliders.
        fn sliders(&mut self) -> [f32; BANDS] {
            self.section.read_with(self.cx, |section, cx| {
                std::array::from_fn(|band| section.eq_sliders[band].read(cx).value().end())
            })
        }

        /// The height the row's state line takes; 0 while it has none.
        fn line_space(&mut self) -> f32 {
            if self.drawn("eq-processing-line") {
                LINE_HEIGHT + logic::ROW_PART_GAP
            } else {
                0.0
            }
        }

        /// The drawn height of the open row.
        fn row_height(&mut self) -> f32 {
            let row = self.cx.debug_bounds("equalizer-row").expect("the row");
            f32::from(row.size.height)
        }

        /// The height the mixer counts for itself.
        fn counted(&mut self) -> f32 {
            self.section
                .read_with(self.cx, |section, cx| section.height(cx))
        }

        /// The centre of the handle in `slot` on screen.
        fn handle(&mut self, slot: usize) -> (f32, f32) {
            let row = self.cx.debug_bounds("equalizer-row").expect("the row");
            let line = self.line_space();
            let plot = Plot::in_graph(
                f32::from(row.left()) + logic::ROW_PADDING,
                f32::from(row.bottom()) - line - GRAPH_BODY_HEIGHT,
                f32::from(row.size.width) - 2.0 * logic::ROW_PADDING,
            );
            let curve = self.graph().expect("the graph");
            plot.handle(&curve.bands[slot].expect("a point"))
        }

        fn down(&mut self, (x, y): (f32, f32)) {
            let at = point(px(x), px(y));
            self.cx
                .simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
            self.draw();
        }

        fn drag(&mut self, (x, y): (f32, f32)) {
            let at = point(px(x), px(y));
            self.cx
                .simulate_mouse_move(at, MouseButton::Left, Modifiers::none());
            self.draw();
        }

        fn up(&mut self, (x, y): (f32, f32)) {
            let at = point(px(x), px(y));
            self.cx
                .simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
            self.draw();
        }

        fn own(&self) -> Option<EqChoice> {
            music(&self.setup).equalizer_own
        }

        fn set_points(&mut self, set: EqPoints) {
            self.setup.handle.set_equalizer_points(MUSIC, set).unwrap();
            self.sync();
        }

        fn saved(&self) -> Value {
            saved_file(&self.setup.dir).map_or(Value::Null, |file| file["apps"][MUSIC].clone())
        }
    }

    #[gpui::test]
    fn the_first_switch_plays_the_sliders_as_points_and_the_sliders_keep_their_curve(
        cx: &mut TestAppContext,
    ) {
        let mut shown = Shown::new("au-eq-switch", WIDE, cx);
        let curve = [5, 0, 0, 0, 0, 0, 0, 0, 0, -3];
        shown
            .setup
            .handle
            .set_equalizer_bands(MUSIC, &curve)
            .unwrap();
        let handle = shown.setup.handle.clone();
        wait_until("tap", || handle.has_taps());
        shown.sync();
        assert_eq!(shown.graph(), None, "an own curve opens with the sliders");

        shown.click(TO_POINTS);
        let app = music(&shown.setup);
        assert_eq!(app.equalizer_own, Some(EqChoice::Points));
        let bands = app.equalizer_points.curve().bands;
        let gains: Vec<_> = bands.iter().map(|band| band.map(|band| band.db)).collect();
        assert_eq!((gains[0], gains[9]), (Some(5.0), Some(-3.0)));
        assert_eq!(gains.iter().flatten().count(), 2);
        let set = app.equalizer_points;
        assert_eq!(shown.setup.source.tap_equalizers()[0].2, set.curve());
        assert_eq!(shown.graph(), Some(set.curve()));
        wait_until("saved", || shown.saved()["equalizer"] == "points");
        assert_eq!(shown.saved()["equalizer_custom"], json!(curve));

        shown.click(TO_POINTS);
        assert_eq!(shown.own(), Some(EqChoice::Points), "shown already");

        shown.click(TO_SLIDERS);
        assert_eq!(shown.graph(), None);
        let app = music(&shown.setup);
        assert_eq!(app.equalizer_own, Some(EqChoice::Custom));
        assert_eq!(app.equalizer_bands.map(i64::from), curve);

        handle.set_equalizer_band(MUSIC, 4, 7).unwrap();
        shown.sync();
        shown.click(TO_POINTS);
        assert_eq!(
            music(&shown.setup).equalizer_points,
            set,
            "only the first switch converts"
        );
    }

    #[gpui::test]
    fn a_drag_plays_at_once_is_saved_and_an_older_state_moves_nothing_back(
        cx: &mut TestAppContext,
    ) {
        let mut shown = Shown::new("au-eq-drag", WIDE, cx);
        let before = points(&[(1000.0, 3.0), (100.0, -6.0)]);
        shown.set_points(before);
        let source = shown.setup.source.clone();
        wait_until("tap", || !source.tap_equalizers().is_empty());
        assert_eq!(shown.graph(), Some(before.curve()));
        let old_apps = shown.setup.handle.apps();

        let (x, y) = shown.handle(1);
        shown.down((x, y));
        let mut seen = Vec::new();
        for step in 1..=3 {
            let step = step as f32;
            shown.drag((x + 20.0 * step, y - 10.0 * step));
            let set = music(&shown.setup).equalizer_points;
            assert_eq!(source.tap_equalizers()[0].2, set.curve(), "heard at once");
            assert_eq!(shown.graph(), Some(set.curve()));
            seen.push(set);
        }
        assert!(seen[0] != before && seen[1] != seen[0] && seen[2] != seen[1]);
        let last = seen[2];
        assert_eq!(last.0[0], before.0[0], "the other point stays");

        let show_old = |shown: &mut Shown| {
            let apps = old_apps.clone();
            shown.model.update(shown.cx, |model, cx| {
                model.apps = apps;
                cx.notify();
            });
            shown.draw();
        };
        show_old(&mut shown);
        assert_eq!(shown.graph(), Some(last.curve()), "under the hand");
        shown.up((x + 60.0, y - 30.0));
        show_old(&mut shown);
        assert_eq!(shown.graph(), Some(last.curve()), "just after the release");
        assert_eq!(music(&shown.setup).equalizer_points, last);
        wait_until("saved", || {
            serde_json::from_value::<EqPoints>(shown.saved()["equalizer_points"].clone())
                .is_ok_and(|saved| saved == last)
        });

        let (x, y) = shown.handle(1);
        shown.down((x, y));
        shown.drag((x, y + 15.0));
        shown.up((x, y + 15.0));
        let dragged = music(&shown.setup).equalizer_points;
        assert_ne!(dragged, last);
        shown.click("eq-chip-rock");
        assert_eq!(shown.own(), Some(EqPreset::Rock.into()));
        let rock = shown.graph().expect("the row keeps its mode");
        assert_eq!(rock.bands.iter().flatten().count(), BANDS);
        shown.click("eq-chip-custom");
        assert_eq!(shown.own(), Some(EqChoice::Points));
        assert_eq!(shown.graph(), Some(dragged.curve()), "the own points again");
    }

    #[gpui::test]
    fn an_app_that_follows_shows_the_masters_curve_until_a_point_is_moved(cx: &mut TestAppContext) {
        let mut shown = Shown::new("au-eq-follow", WIDE, cx);
        let handle = shown.setup.handle.clone();
        handle.set_master_equalizer_on(true);
        handle.set_master_equalizer(EqPreset::Rock.into()).unwrap();
        shown.sync();
        shown.click(TO_POINTS);
        assert_eq!(shown.own(), None, "it goes on following");
        let rock = shown.graph().expect("the graph");
        assert_eq!(rock.bands[0].map(|band| band.db), Some(5.0));

        handle.set_master_equalizer(EqPreset::Vocal.into()).unwrap();
        shown.sync();
        let vocal = shown.graph().expect("the graph");
        assert_eq!(vocal.bands[0].map(|band| band.db), Some(-2.0));

        let (x, y) = shown.handle(5);
        shown.down((x, y));
        shown.drag((x, y + 30.0));
        shown.up((x, y + 30.0));
        let app = music(&shown.setup);
        assert_eq!(app.equalizer_own, Some(EqChoice::Points));
        let own = app.equalizer_points.curve();
        assert_eq!(own.bands[0], vocal.bands[0], "from the master's curve");
        assert!(own.bands[5] != vocal.bands[5]);
        assert_eq!(
            handle.master_equalizer().choice,
            EqPreset::Vocal.into(),
            "the master is untouched"
        );

        shown.click(TO_SLIDERS);
        assert_eq!(shown.own(), None, "what the sliders showed before");

        let master = points(&[(300.0, 4.0)]);
        handle.set_master_equalizer_points(master).unwrap();
        shown.sync();
        assert_eq!(shown.graph(), Some(master.curve()), "the master's points");
        shown.click(TO_SLIDERS);
        assert_eq!(shown.graph(), None);
        assert_eq!(shown.own(), Some(EqChoice::Custom));
    }

    #[gpui::test]
    fn a_tap_that_fails_puts_the_earlier_points_back_in_the_graph(cx: &mut TestAppContext) {
        let mut shown = Shown::new("au-eq-fail", WIDE, cx);
        let before = points(&[(500.0, 0.0)]);
        shown.set_points(before);
        shown.setup.source.fail_taps(Some(TapError::Refused {
            step: "create the tap",
            status: 1,
        }));
        let (x, y) = shown.handle(0);
        shown.down((x, y));
        shown.drag((x, y - 30.0));
        assert!(shown.graph() != Some(before.curve()));
        shown.up((x, y - 30.0));
        wait_until("failure", || music(&shown.setup).tap_error.is_some());
        shown.sync();
        assert_eq!(shown.graph(), Some(before.curve()));
        assert!(shown.drawn(TO_SLIDERS), "the row stays");
    }

    #[gpui::test]
    fn the_row_is_as_high_as_the_mixer_counts_in_both_modes(cx: &mut TestAppContext) {
        for (name, width) in [("au-eq-high-w", WIDE), ("au-eq-high-n", NARROW)] {
            let mut shown = Shown::new(name, width, cx);
            let mut wanted = Vec::new();
            for (id, mode) in [(TO_POINTS, EqMode::Points), (TO_SLIDERS, EqMode::Sliders)] {
                shown.click(id);
                let row = shown.cx.debug_bounds("equalizer-row").expect("the row");
                assert_eq!(
                    f32::from(row.size.height),
                    logic::switched_equalizer_row_height(mode, app_eq_cells(0), width),
                    "{mode:?} at {width}"
                );
                let switch = shown.cx.debug_bounds(TO_POINTS).expect("the switch");
                assert_eq!(
                    f32::from(row.right() - switch.right()),
                    logic::ROW_PADDING,
                    "at the right edge"
                );
                if mode == EqMode::Points {
                    for id in [
                        ADD,
                        REMOVE,
                        "eq-kind-peak",
                        "eq-kind-high-shelf",
                        "eq-width",
                    ] {
                        let button = shown.cx.debug_bounds(id).expect(id);
                        assert!(button.bottom() <= row.bottom() && button.right() <= row.right());
                    }
                }
                wanted.push(
                    shown
                        .section
                        .read_with(shown.cx, |view, cx| view.height(cx)),
                );
            }
            let more = EqMode::Points.body_height() - EqMode::Sliders.body_height();
            assert_eq!(wanted[0] - wanted[1], more, "the popover follows");
        }
    }

    #[gpui::test]
    fn a_double_click_on_a_rows_equalizer_opens_it_and_no_other(cx: &mut TestAppContext) {
        let mut shown = Shown::new("au-eq-double-click", WIDE, cx);
        let apps = shown.setup.handle.apps();
        let is_other = |app: &&AudioApp| app.controllable && app.name != "Music";
        let other = row_key(apps.iter().find(is_other).expect("another app"));
        let selector: &'static str = format!("equalizer-{other}").leak();
        let position = shown.cx.debug_bounds(selector).expect(selector).center();
        for click_count in [1, 2, 3] {
            shown.cx.simulate_event(gpui::MouseDownEvent {
                button: gpui::MouseButton::Left,
                position,
                click_count,
                ..Default::default()
            });
            shown.cx.simulate_event(gpui::MouseUpEvent {
                button: gpui::MouseButton::Left,
                position,
                click_count,
                ..Default::default()
            });
            shown.draw();
            let open = shown
                .model
                .read_with(shown.cx, |model, _| model.extra_open.clone());
            assert_eq!(open, Some(row_of(&other)), "{click_count}");
        }
    }

    #[gpui::test]
    fn each_app_has_its_own_graph_and_a_row_that_goes_takes_it_along(cx: &mut TestAppContext) {
        let mut shown = Shown::new("au-eq-goes", WIDE, cx);
        let set = points(&[(1000.0, 3.0)]);
        shown.set_points(set);
        let id = |shown: &mut Shown| {
            shown.section.read_with(shown.cx, |section, _| {
                section
                    .eq_graph
                    .as_ref()
                    .map(|graph| graph.view.entity_id())
            })
        };
        let first = id(&mut shown).expect("the graph");
        shown.sync();
        assert_eq!(id(&mut shown), Some(first), "kept while the row is open");

        let open = |shown: &mut Shown, row: Option<ExtraRow>| {
            shown.model.update(shown.cx, |model, cx| {
                model.extra_open = row;
                cx.notify();
            });
            shown.draw();
        };
        let apps = shown.setup.handle.apps();
        let is_other = |app: &&AudioApp| app.controllable && app.name != "Music";
        let other = apps.iter().find(is_other).expect("another app");
        let (other_id, other) = (other.key().expect("its id"), row_key(other));
        open(&mut shown, Some(row_of(&other)));
        assert_eq!(id(&mut shown), None, "the other app shows sliders");
        shown.click(TO_POINTS);
        let second = id(&mut shown).expect("a graph of its own");
        assert_ne!(second, first);
        assert_eq!(music(&shown.setup).equalizer_points, set);

        let handle = shown.setup.handle.clone();
        let others = points(&[(200.0, -4.0)]);
        handle.set_equalizer_points(&other_id, others).unwrap();
        shown.sync();
        open(&mut shown, Some(row_of(MUSIC)));
        let third = id(&mut shown).expect("Music's graph");
        assert_eq!(shown.graph(), Some(set.curve()));
        open(&mut shown, Some(row_of(&other)));
        assert_ne!(id(&mut shown), Some(third));
        assert_eq!(shown.graph(), Some(others.curve()));
        let (x, y) = shown.handle(0);
        shown.down((x, y));
        shown.drag((x, y - 20.0));
        shown.up((x, y - 20.0));
        assert_eq!(music(&shown.setup).equalizer_points, set, "not Music's");
        assert_ne!(handle.kept_equalizer_points(&other_id), others);
        open(&mut shown, None);
        assert_eq!(id(&mut shown), None, "closed");

        open(&mut shown, Some(row_of(MUSIC)));
        assert!(id(&mut shown).is_some());
        let without_music = scene().into_iter().filter(|process| process.pid.0 != 200);
        let source = shown.setup.source.clone();
        source.emit(without_music.collect(), Some("speakers"));
        let handle = shown.setup.handle.clone();
        wait_until("gone", || {
            handle.apps().iter().all(|app| app.name != "Music")
        });
        shown.sync();
        assert_eq!(id(&mut shown), None, "the app is gone");
    }

    #[gpui::test]
    fn a_follower_is_flat_while_the_master_is_off_and_its_state_line_adds_its_height(
        cx: &mut TestAppContext,
    ) {
        for (name, width) in [("au-eq-off-w", WIDE), ("au-eq-off-n", NARROW)] {
            let mut shown = Shown::new(name, width, cx);
            let handle = shown.setup.handle.clone();
            handle.set_master_equalizer_on(true);
            handle.set_master_equalizer(EqPreset::Rock.into()).unwrap();
            let rock = EqPreset::Rock.gains().0;
            let line = LINE_HEIGHT + logic::ROW_PART_GAP;
            for (id, mode) in [(TO_SLIDERS, EqMode::Sliders), (TO_POINTS, EqMode::Points)] {
                let own_height = logic::switched_equalizer_row_height(mode, app_eq_cells(0), width);
                let mut counted = Vec::new();
                for on in [false, true, false] {
                    handle.set_master_equalizer_on(on);
                    shown.sync();
                    shown.click(id);
                    let at = format!("{mode:?} at {width}, master on: {on}");
                    assert_eq!(shown.own(), None, "{at}");
                    let curve = if on { rock } else { [0.0; BANDS] };
                    assert_eq!(shown.sliders(), curve, "{at}");
                    let points = graph::points_of_sliders(EqGains(curve));
                    let points = EqPoints::from_curve(&points).curve();
                    let graph = (mode == EqMode::Points).then_some(points);
                    assert_eq!(shown.graph(), graph, "{at}");
                    let line = if on { line } else { 0.0 };
                    assert_eq!(shown.line_space(), line, "{at}");
                    assert_eq!(shown.row_height(), own_height + line, "{at}");
                    counted.push(shown.counted());
                }
                assert_eq!(counted[1] - counted[0], line, "{mode:?} at {width}");
                assert_eq!(counted[2], counted[0]);
            }
            assert_eq!(
                handle.master_equalizer().choice,
                EqPreset::Rock.into(),
                "the master is kept"
            );
        }
    }

    #[gpui::test]
    fn back_to_the_sliders_follows_a_master_on_points_only_while_it_is_off(
        cx: &mut TestAppContext,
    ) {
        let mut shown = Shown::new("au-eq-off-back", WIDE, cx);
        let handle = shown.setup.handle.clone();
        handle.set_master_equalizer_on(true);
        handle
            .set_master_equalizer_points(points(&[(300.0, 4.0)]))
            .unwrap();
        for (on, wanted) in [(false, None), (true, Some(EqChoice::Custom))] {
            shown.set_points(EqPoints::default());
            handle.follow_master_equalizer(MUSIC).unwrap();
            handle.set_master_equalizer_on(false);
            shown.sync();
            shown.click(TO_SLIDERS);
            assert_eq!(shown.graph(), None, "the master's points do not play");
            shown.click(TO_POINTS);
            assert_eq!(shown.graph(), Some(EqCurve::default()), "flat");
            shown.set_points(points(&[(1000.0, 3.0)]));
            handle.set_master_equalizer_on(on);
            shown.sync();
            shown.click(TO_SLIDERS);
            assert_eq!(shown.graph(), None);
            assert_eq!(shown.own(), wanted, "master on: {on}");
        }
    }

    #[gpui::test]
    fn the_keyboard_reaches_the_switch_and_moves_a_point(cx: &mut TestAppContext) {
        let mut shown = Shown::new("au-eq-keys", WIDE, cx);
        let before = points(&[(1000.0, 3.0)]);
        shown.set_points(before);
        let volume = music(&shown.setup).volume;
        let set = |shown: &Shown| music(&shown.setup).equalizer_points;
        let press = |shown: &mut Shown, key: &'static str| {
            shown.cx.simulate_keystrokes(key);
            // A button is pressed when the key comes up.
            let keystroke = Keystroke::parse(key).unwrap();
            shown.cx.simulate_event(KeyUpEvent { keystroke });
            shown.draw();
        };
        let mut stops = 0;
        while set(&shown) == before {
            stops += 1;
            assert!(stops < 100, "the point has no Tab stop");
            shown.cx.update(|window, cx| window.focus_next(cx));
            press(&mut shown, "up");
        }
        for _ in 0..4 {
            press(&mut shown, "up");
        }
        let moved = points(&[(1000.0, 5.5)]);
        assert_eq!(set(&shown), moved, "each repeat of the key");
        assert_eq!(shown.graph(), Some(moved.curve()));
        assert_eq!(music(&shown.setup).volume, volume);
        wait_until("saved", || {
            shown.saved()["equalizer_points"][0]["db"] == json!(5.5)
        });

        let back = |shown: &mut Shown, stops: usize| {
            for _ in 0..stops {
                shown.cx.update(|window, cx| window.focus_prev(cx));
            }
        };
        back(&mut shown, app_eq_cells(0) + 2);
        press(&mut shown, "space");
        assert_eq!(shown.graph(), None, "Sliders");
        shown.cx.update(|window, cx| window.focus_next(cx));
        press(&mut shown, "enter");
        assert_eq!(shown.graph(), Some(moved.curve()), "Points");
    }

    const ADD: &str = "eq-add-point";
    const REMOVE: &str = "eq-remove-point";

    impl Shown<'_> {
        fn press(&mut self, key: &'static str) {
            self.cx.simulate_keystrokes(key);
            // A button is pressed when the key comes up.
            let keystroke = Keystroke::parse(key).unwrap();
            self.cx.simulate_event(KeyUpEvent { keystroke });
            self.draw();
        }

        fn double_click(&mut self, (x, y): (f32, f32)) {
            for click_count in [1, 2] {
                click_at(point(px(x), px(y)), click_count, self.cx);
                self.draw();
            }
        }

        fn wait_saved(&mut self, wanted: EqPoints) {
            wait_until("saved", || {
                let saved = self.saved();
                saved["equalizer"] == "points"
                    && serde_json::from_value::<EqPoints>(saved["equalizer_points"].clone())
                        .is_ok_and(|saved| saved == wanted)
            });
        }
    }

    #[gpui::test]
    fn a_flat_app_gets_its_first_point_from_the_button(cx: &mut TestAppContext) {
        let mut shown = Shown::new("au-eq-add-first", WIDE, cx);
        let handle = shown.setup.handle.clone();
        handle.set_equalizer(MUSIC, EqPreset::Flat.into()).unwrap();
        shown.sync();
        shown.click(TO_POINTS);
        assert_eq!(shown.graph(), Some(EqCurve::default()));
        let old_apps = handle.apps();

        shown.click(ADD);
        let added = music(&shown.setup).equalizer_points;
        assert_eq!(shown.own(), Some(EqChoice::Points));
        assert_eq!(shown.graph(), Some(added.curve()));
        let gains: Vec<_> = added
            .curve()
            .bands
            .iter()
            .flatten()
            .map(|band| band.db)
            .collect();
        assert_eq!(gains, [0.0]);
        shown.model.update(shown.cx, |model, cx| {
            model.apps = old_apps;
            cx.notify();
        });
        shown.draw();
        assert_eq!(shown.graph(), Some(added.curve()), "an older state waits");
        shown.wait_saved(added);

        shown.sync();
        shown.press("up");
        let moved = music(&shown.setup).equalizer_points;
        assert_eq!(moved.curve().bands[0].map(|band| band.db), Some(0.5));

        shown.press("backspace");
        assert_eq!(shown.graph(), Some(EqCurve::default()));
        assert_eq!(shown.own(), Some(EqChoice::Points), "the graph stays");
        shown.wait_saved(EqPoints::default());
    }

    #[gpui::test]
    fn a_point_added_or_removed_is_heard_at_once_and_saved(cx: &mut TestAppContext) {
        let mut shown = Shown::new("au-eq-add-heard", WIDE, cx);
        let before = points(&[(1000.0, 3.0), (100.0, -6.0)]);
        shown.set_points(before);
        let source = shown.setup.source.clone();
        wait_until("tap", || !source.tap_equalizers().is_empty());
        let (x, y) = shown.handle(0);
        shown.double_click((x + 100.0, y - 20.0));
        let added = music(&shown.setup).equalizer_points;
        assert_eq!(added.0.iter().flatten().count(), 3);
        assert_eq!(source.tap_equalizers()[0].2, added.curve());
        shown.wait_saved(added);

        shown.click(REMOVE);
        let left = music(&shown.setup).equalizer_points;
        assert_eq!(left, before, "the added one was selected");
        assert_eq!(source.tap_equalizers()[0].2, before.curve());
        shown.wait_saved(before);
    }

    #[gpui::test]
    fn a_follower_that_adds_a_point_gets_its_own(cx: &mut TestAppContext) {
        let mut shown = Shown::new("au-eq-add-follow", WIDE, cx);
        let handle = shown.setup.handle.clone();
        let master = points(&[(300.0, 4.0)]);
        handle.set_master_equalizer_on(true);
        handle.set_master_equalizer_points(master).unwrap();
        shown.sync();
        assert_eq!(shown.own(), None);
        shown.click(ADD);
        assert_eq!(shown.own(), Some(EqChoice::Points));
        let own = music(&shown.setup).equalizer_points;
        assert_eq!(own.0[0], master.0[0], "from the master's curve");
        assert_eq!(own.0.iter().flatten().count(), 2);
        assert_eq!(handle.master_equalizer().points, master);
    }

    #[gpui::test]
    fn a_followers_points_come_back_when_the_graph_is_opened_again(cx: &mut TestAppContext) {
        for (name, master_on) in [("au-eq-back-off", false), ("au-eq-back-on", true)] {
            let mut shown = Shown::new(name, WIDE, cx);
            let handle = shown.setup.handle.clone();
            let source = shown.setup.source.clone();
            handle.set_master_equalizer_on(true);
            handle.set_master_equalizer_band(4, 6).unwrap();
            handle.set_master_equalizer_on(master_on);
            shown.sync();

            shown.click(TO_POINTS);
            assert_eq!(shown.own(), None, "{name}: nothing is kept yet");
            shown.click(ADD);
            let (x, y) = shown.handle(0);
            shown.down((x, y));
            shown.drag((x, y - 30.0));
            shown.up((x, y - 30.0));
            let kept = music(&shown.setup).equalizer_points;
            assert!(!kept.curve().is_flat(), "{name}");
            assert_eq!(shown.own(), Some(EqChoice::Points), "{name}");

            shown.click(TO_SLIDERS);
            assert_eq!(shown.own(), None, "{name}: it follows again");
            assert_eq!(shown.graph(), None, "{name}");

            shown.click(TO_POINTS);
            assert_eq!(shown.own(), Some(EqChoice::Points), "{name}");
            assert_eq!(shown.graph(), Some(kept.curve()), "{name}: shown");
            wait_until("the kept points play", || {
                let taps = source.tap_equalizers();
                taps.iter().any(|tap| tap.2 == kept.curve())
            });
            shown.wait_saved(kept);

            shown.click(ADD);
            let more = music(&shown.setup).equalizer_points;
            let count = |points: EqPoints| points.0.iter().flatten().count();
            assert_eq!(count(more), count(kept) + 1, "{name}");
            for slot in 0..BANDS {
                if kept.0[slot].is_some() {
                    assert_eq!(more.0[slot], kept.0[slot], "{name}: point {slot} stays");
                }
            }

            shown.click(TO_SLIDERS);
            assert_eq!(shown.own(), None, "{name}: back to following once more");
        }
    }

    #[gpui::test]
    fn a_failed_tap_takes_the_added_point_back(cx: &mut TestAppContext) {
        let mut shown = Shown::new("au-eq-add-fail", WIDE, cx);
        let before = points(&[(500.0, 0.0)]);
        shown.set_points(before);
        shown.setup.source.fail_taps(Some(TapError::Refused {
            step: "create the tap",
            status: 1,
        }));
        let (x, y) = shown.handle(0);
        shown.double_click((x + 100.0, y - 30.0));
        wait_until("failure", || music(&shown.setup).tap_error.is_some());
        shown.sync();
        assert_eq!(shown.graph(), Some(before.curve()));
    }

    #[gpui::test]
    fn the_keyboard_presses_the_buttons_and_the_mixer_keeps_its_backspace(cx: &mut TestAppContext) {
        let mut shown = Shown::new("au-eq-add-keys", NARROW, cx);
        shown.set_points(points(&[(1000.0, 3.0)]));
        let handle = shown.setup.handle.clone();
        handle.set_volume(MUSIC, 40).unwrap();
        shown.sync();
        let count = |shown: &Shown| {
            let points = music(&shown.setup).equalizer_points;
            points.0.iter().flatten().count()
        };
        let at = shown.handle(0);
        shown.down(at);
        shown.up(at);
        for (key, more) in [("space", 2), ("enter", 3)] {
            let mut stops = 0;
            while count(&shown) < more {
                stops += 1;
                assert!(stops < 5, "no Tab stop");
                shown.cx.update(|window, cx| window.focus_next(cx));
                shown.press(key);
                if count(&shown) < more {
                    shown.press("escape");
                }
            }
        }
        shown.press("delete");
        assert_eq!(count(&shown), 2);
        shown.press("backspace");
        assert_eq!(count(&shown), 1);
        assert_eq!(music(&shown.setup).volume, 40);

        for _ in 0..2 {
            shown.cx.update(|window, cx| window.focus_next(cx));
        }
        shown.press("enter");
        assert_eq!(count(&shown), 0);
        shown.press("backspace");
        assert_eq!(music(&shown.setup).volume, 40, "held until none was left");

        shown.section.update_in(shown.cx, |section, window, cx| {
            section.selected = Some(MUSIC.into());
            window.focus(&section.focus, cx);
        });
        shown.draw();
        shown.press("backspace");
        assert_eq!(music(&shown.setup).volume, 100, "the mixer's own key");
    }

    const LOW_SHELF: &str = "eq-kind-low-shelf";

    /// `points` with the kind of the one in `slot` changed, as stored.
    fn with_kind(points: EqPoints, slot: usize, kind: BandKind) -> EqPoints {
        EqPoints::from_curve(&graph::set_kind(&points.curve(), slot, kind))
    }

    impl Shown<'_> {
        /// Selects the point in `slot` with a click on its handle.
        fn pick(&mut self, slot: usize) {
            let at = self.handle(slot);
            self.down(at);
            self.up(at);
        }
    }

    #[gpui::test]
    fn a_new_kind_is_heard_at_once_and_saved(cx: &mut TestAppContext) {
        let mut shown = Shown::new("au-eq-kind", NARROW, cx);
        let before = points(&[(1000.0, 3.0), (100.0, -6.0)]);
        shown.set_points(before);
        let source = shown.setup.source.clone();
        wait_until("tap", || !source.tap_equalizers().is_empty());
        shown.pick(1);
        shown.click(LOW_SHELF);
        let set = music(&shown.setup).equalizer_points;
        assert_eq!(set, with_kind(before, 1, BandKind::LowShelf));
        assert_ne!(set, before);
        assert_eq!(source.tap_equalizers()[0].2, set.curve());
        assert_eq!(shown.graph(), Some(set.curve()));
        shown.wait_saved(set);
    }

    #[gpui::test]
    fn a_follower_that_changes_a_kind_gets_its_own_points(cx: &mut TestAppContext) {
        let mut shown = Shown::new("au-eq-kind-follow", WIDE, cx);
        let handle = shown.setup.handle.clone();
        let master = points(&[(300.0, 4.0), (5000.0, 2.0)]);
        handle.set_master_equalizer_on(true);
        handle.set_master_equalizer_points(master).unwrap();
        shown.sync();
        shown.pick(0);
        assert_eq!(shown.own(), None, "a selection changes nothing");
        shown.click(LOW_SHELF);
        assert_eq!(shown.own(), Some(EqChoice::Points));
        let own = music(&shown.setup).equalizer_points;
        assert_eq!(own, with_kind(master, 0, BandKind::LowShelf));
        assert_eq!(handle.master_equalizer().points, master);
    }

    #[gpui::test]
    fn a_failed_tap_puts_the_kind_chosen_before_back(cx: &mut TestAppContext) {
        let mut shown = Shown::new("au-eq-kind-fail", WIDE, cx);
        let flat = points(&[(500.0, 0.0)]);
        shown.set_points(flat);
        shown.setup.source.fail_taps(Some(TapError::Refused {
            step: "create the tap",
            status: 1,
        }));
        shown.pick(0);
        shown.click(LOW_SHELF);
        let shelf = with_kind(flat, 0, BandKind::LowShelf);
        let (x, y) = shown.handle(0);
        shown.down((x, y));
        shown.up((x, y));
        shown.press("up");
        wait_until("failure", || music(&shown.setup).tap_error.is_some());
        shown.sync();
        assert_eq!(shown.graph(), Some(shelf.curve()));
        assert_eq!(music(&shown.setup).equalizer_points, shelf);
    }

    #[gpui::test]
    fn a_new_width_is_heard_during_the_drag_and_saved_at_its_end(cx: &mut TestAppContext) {
        let mut shown = Shown::new("au-eq-width", NARROW, cx);
        let before = points(&[(1000.0, 3.0), (100.0, -6.0)]);
        shown.set_points(before);
        shown.wait_saved(before);
        let source = shown.setup.source.clone();
        wait_until("tap", || !source.tap_equalizers().is_empty());
        shown.pick(1);
        let slider = shown.cx.debug_bounds("eq-width").expect("the slider");
        let y = f32::from(slider.center().y);
        let (left, right) = (f32::from(slider.left()), f32::from(slider.right()));
        shown.down((left + 30.0, y));
        let mut seen = vec![before];
        for x in [left + 60.0, (left + right) / 2.0, right - 20.0] {
            shown.drag((x, y));
            let set = music(&shown.setup).equalizer_points;
            assert_eq!(source.tap_equalizers()[0].2, set.curve(), "heard at once");
            assert_ne!(Some(&set), seen.last());
            seen.push(set);
        }
        shown.up((right - 20.0, y));
        let last = music(&shown.setup).equalizer_points;
        assert_eq!(Some(&last), seen.last());
        assert_eq!(last.0[0], before.0[0], "the other point stays");
        shown.wait_saved(last);
        shown.sync();
        assert_eq!(shown.graph(), Some(last.curve()));
        shown.press("left");
        assert_ne!(
            music(&shown.setup).equalizer_points,
            last,
            "it has the focus"
        );
    }

    #[gpui::test]
    fn a_failed_tap_puts_the_width_set_before_back(cx: &mut TestAppContext) {
        let mut shown = Shown::new("au-eq-width-fail", WIDE, cx);
        let flat = points(&[(500.0, 0.0)]);
        shown.set_points(flat);
        shown.setup.source.fail_taps(Some(TapError::Refused {
            step: "create the tap",
            status: 1,
        }));
        shown.pick(0);
        shown.click("eq-width");
        let wide = music(&shown.setup).equalizer_points;
        assert_ne!(wide, flat);
        shown.pick(0);
        shown.press("up");
        wait_until("failure", || music(&shown.setup).tap_error.is_some());
        shown.sync();
        assert_eq!(shown.graph(), Some(wide.curve()));
    }

    #[gpui::test]
    fn a_follower_that_sets_a_width_gets_its_own_points(cx: &mut TestAppContext) {
        let mut shown = Shown::new("au-eq-width-follow", WIDE, cx);
        let handle = shown.setup.handle.clone();
        let master = points(&[(300.0, 4.0)]);
        handle.set_master_equalizer_on(true);
        handle.set_master_equalizer_points(master).unwrap();
        shown.sync();
        shown.pick(0);
        shown.click("eq-width");
        assert_eq!(shown.own(), Some(EqChoice::Points));
        assert_ne!(music(&shown.setup).equalizer_points, master);
        assert_eq!(handle.master_equalizer().points, master);
    }

    const RESET: &str = "eq-reset";

    #[gpui::test]
    fn reset_removes_every_point_and_the_sliders_keep_their_curve(cx: &mut TestAppContext) {
        let mut shown = Shown::new("au-eq-reset", WIDE, cx);
        let handle = shown.setup.handle.clone();
        let source = shown.setup.source.clone();
        let curve = [4, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        handle.set_equalizer_bands(MUSIC, &curve).unwrap();
        let ten: Vec<_> = (1..=BANDS).map(|at| (150.0 * at as f32, 3.0)).collect();
        for set in [points(&[(500.0, 3.0)]), points(&ten)] {
            shown.set_points(set);
            wait_until("tap", || !source.tap_equalizers().is_empty());
            let old_apps = handle.apps();
            shown.click(RESET);
            assert_eq!(shown.graph(), Some(EqCurve::default()));
            assert_eq!(shown.own(), Some(EqChoice::Points), "the graph stays");
            assert!(music(&shown.setup).equalizer_points.is_empty());
            wait_until("not heard", || {
                let taps = source.tap_equalizers();
                taps.iter().all(|tap| tap.2.is_flat())
            });
            shown.model.update(shown.cx, |model, cx| {
                model.apps = old_apps;
                cx.notify();
            });
            shown.draw();
            assert_eq!(shown.graph(), Some(EqCurve::default()), "an old state");
            shown.wait_saved(EqPoints::default());
            shown.sync();
            shown.press("space");
            let added = music(&shown.setup).equalizer_points;
            assert_eq!(added.0.iter().flatten().count(), 1);
        }
        assert_eq!(shown.saved()["equalizer_custom"], json!(curve));

        shown.click(RESET);
        assert!(music(&shown.setup).equalizer_points.is_empty());
        shown.press("space");
        let one = music(&shown.setup).equalizer_points;
        assert!(!one.is_empty());

        shown.click("eq-chip-rock");
        shown.click(RESET);
        assert_eq!(shown.own(), Some(EqPreset::Rock.into()));
        assert_eq!(handle.kept_equalizer_points(MUSIC), one);

        shown.click("eq-chip-custom");
        shown.click(TO_SLIDERS);
        assert_eq!(shown.sliders().map(|db| db as i64)[0], 4);
        shown.click(RESET);
        assert_eq!(shown.sliders(), [0.0; BANDS]);
        assert_eq!(handle.kept_equalizer_points(MUSIC), one, "only the sliders");
    }

    #[gpui::test]
    fn reset_is_off_while_there_is_no_point_of_the_apps_own(cx: &mut TestAppContext) {
        let mut shown = Shown::new("au-eq-reset-off", NARROW, cx);
        let handle = shown.setup.handle.clone();
        let master = points(&[(300.0, 4.0)]);
        handle.set_master_equalizer_on(true);
        handle.set_master_equalizer_points(master).unwrap();
        shown.sync();
        let place = shown.cx.debug_bounds(RESET).expect("shown");
        shown.click(RESET);
        assert_eq!(shown.own(), None, "a follower");
        assert_eq!(handle.master_equalizer().points, master);

        shown.set_points(points(&[(1000.0, 3.0)]));
        assert_eq!(shown.cx.debug_bounds(RESET), Some(place), "in place");
        shown.click(RESET);
        assert!(music(&shown.setup).equalizer_points.is_empty());
        shown.click(RESET);
        assert_eq!(shown.own(), Some(EqChoice::Points));
        assert_eq!(shown.cx.debug_bounds(RESET), Some(place));
    }

    impl Shown<'_> {
        /// `Shown::new` with the master turned on and its row open in place of Music's.
        fn master<'a>(name: &str, width: f32, cx: &'a mut TestAppContext) -> Shown<'a> {
            let mut shown = Shown::new(name, width, cx);
            shown.setup.handle.set_master_equalizer_on(true);
            shown.open_master();
            shown.sync();
            shown
        }

        fn open_master(&mut self) {
            let section = self.section.clone();
            section.update(self.cx, |section, cx| {
                assert!(!section.strips(cx));
                section.open_master(cx);
            });
            self.draw();
        }

        fn open(&mut self, row: Option<ExtraRow>) {
            self.model.update(self.cx, |model, cx| {
                model.extra_open = row;
                cx.notify();
            });
            self.draw();
        }

        fn set_master_points(&mut self, set: EqPoints) {
            let handle = &self.setup.handle;
            handle.set_master_equalizer_points(set).unwrap();
            self.sync();
        }

        fn saved_master(&self) -> Option<EqPoints> {
            let file = saved_file(&self.setup.dir)?;
            serde_json::from_value(file.get("master_equalizer_points")?.clone()).ok()
        }

        /// The graph's target and view.
        fn graph_of(&mut self) -> Option<(EqTarget, gpui::EntityId)> {
            self.section.read_with(self.cx, |section, _| {
                let graph = section.eq_graph.as_ref()?;
                Some((graph.target.clone(), graph.view.entity_id()))
            })
        }
    }

    #[gpui::test]
    fn the_masters_row_has_the_switch_only_while_the_master_is_on(cx: &mut TestAppContext) {
        let mut shown = Shown::master("au-eq-m-on", WIDE, cx);
        let handle = shown.setup.handle.clone();
        let set = points(&[(300.0, 4.0)]);
        shown.set_master_points(set);
        for on in [true, false, true] {
            handle.set_master_equalizer_on(on);
            shown.sync();
            assert_eq!(shown.drawn("equalizer-row"), on);
            assert_eq!(shown.drawn(TO_POINTS), on);
            assert_eq!(shown.drawn(TO_SLIDERS), on);
            assert_eq!(shown.graph(), on.then_some(set.curve()), "on: {on}");
        }
    }

    #[gpui::test]
    fn without_an_app_equalizer_the_master_has_no_switch(cx: &mut TestAppContext) {
        use toolcrab_platform::{Capability, Support};
        let file = r#"{"version":1,"apps":{},"master_equalizer":"points","master_equalizer_points":[{"hz":100,"db":3,"q":1,"kind":"peak"}]}"#;
        for (name, support) in [
            ("au-eq-m-absent", Support::Absent),
            ("au-eq-m-offered", Support::Available),
        ] {
            let offered = support == Support::Available;
            let capabilities = native_boost().with(Capability::AppEqualizer, support);
            let mut shown = Shown::of(saved_setup(name, file, capabilities), WIDE, cx);
            shown.setup.handle.set_master_equalizer_on(true);
            shown.open_master();
            shown.sync();
            assert_eq!(shown.drawn("equalizer-row"), offered);
            assert_eq!(shown.drawn(TO_POINTS), offered);
            assert_eq!(shown.graph().is_some(), offered);
        }
    }

    #[gpui::test]
    fn the_masters_switch_keeps_its_preset_its_curve_and_its_points(cx: &mut TestAppContext) {
        let mut shown = Shown::master("au-eq-m-switch", WIDE, cx);
        let handle = shown.setup.handle.clone();
        let source = shown.setup.source.clone();
        let mut curve = [0; BANDS];
        (curve[0], curve[9]) = (5, -3);
        handle.set_master_equalizer_bands(&curve).unwrap();
        wait_until("a tap for each app", || source.tap_equalizers().len() == 3);
        shown.sync();
        assert_eq!(shown.graph(), None, "an own curve opens with the sliders");

        shown.click(TO_POINTS);
        let master = handle.master_equalizer();
        assert_eq!(master.choice, EqChoice::Points);
        let set = master.points;
        let gains: Vec<_> = set.curve().bands.iter().flatten().map(|b| b.db).collect();
        assert_eq!(gains, [5.0, -3.0]);
        assert_eq!(shown.graph(), Some(set.curve()));
        for (pids, _, heard) in source.tap_equalizers() {
            assert_eq!(heard, set.curve(), "{pids:?}");
        }
        assert_eq!(shown.own(), None, "Music goes on following");

        shown.click(TO_SLIDERS);
        assert_eq!(shown.graph(), None);
        let master = handle.master_equalizer();
        assert_eq!(master.choice, EqChoice::Custom);
        assert_eq!(shown.sliders().map(|db| db as i64), curve);
        assert_eq!(master.points, set, "kept");

        shown.click("eq-chip-rock");
        assert_eq!(shown.graph(), None, "a preset keeps the mode");
        shown.click(TO_POINTS);
        assert_eq!(
            handle.master_equalizer().choice,
            EqChoice::Points,
            "the kept points play"
        );
        assert_eq!(shown.graph(), Some(set.curve()), "not converted again");
        shown.click(TO_SLIDERS);
        assert_eq!(handle.master_equalizer().choice, EqPreset::Rock.into());
        assert_eq!(handle.master_equalizer().custom.map(i64::from), curve);
    }

    #[gpui::test]
    fn a_drag_in_the_masters_graph_plays_in_every_follower_and_the_release_saves(
        cx: &mut TestAppContext,
    ) {
        let mut shown = Shown::master("au-eq-m-drag", WIDE, cx);
        let handle = shown.setup.handle.clone();
        let source = shown.setup.source.clone();
        let own = points(&[(2000.0, -5.0)]);
        shown.set_points(own);
        let before = points(&[(1000.0, 3.0), (100.0, -6.0)]);
        shown.set_master_points(before);
        wait_until("taps", || source.tap_equalizers().len() == 3);
        wait_until("saved", || shown.saved_master() == Some(before));
        let old = handle.master_equalizer();

        let (x, y) = shown.handle(1);
        shown.down((x, y));
        let mut last = before;
        for step in 1..=3 {
            let step = step as f32;
            shown.drag((x + 20.0 * step, y - 10.0 * step));
            let set = handle.master_equalizer().points;
            assert_ne!(set, last);
            assert_eq!(set.0[0], before.0[0], "the other point stays");
            assert_eq!(shown.graph(), Some(set.curve()));
            let heard = source.tap_equalizers().into_iter().map(|tap| tap.2);
            let (follow, others): (Vec<_>, Vec<_>) = heard.partition(|c| *c == set.curve());
            assert_eq!(follow.len(), 2, "heard at once");
            assert_eq!(others, [own.curve()], "Music plays its own");
            last = set;
        }
        assert_eq!(shown.saved_master(), Some(before), "not saved yet");
        shown.up((x + 60.0, y - 30.0));
        shown.model.update(shown.cx, |model, cx| {
            model.master_equalizer = old;
            cx.notify();
        });
        shown.draw();
        assert_eq!(shown.graph(), Some(last.curve()), "an older state waits");
        wait_until("saved", || shown.saved_master() == Some(last));
        assert_eq!(handle.master_equalizer().points, last);
        assert_eq!(music(&shown.setup).equalizer_points, own);
    }

    #[gpui::test]
    fn reset_removes_the_masters_points_and_keeps_its_sliders(cx: &mut TestAppContext) {
        let mut shown = Shown::master("au-eq-m-reset", WIDE, cx);
        let handle = shown.setup.handle.clone();
        let mut curve = [0; BANDS];
        curve[0] = 4;
        handle.set_master_equalizer_bands(&curve).unwrap();
        let own = points(&[(2000.0, -5.0)]);
        shown.set_points(own);
        shown.set_master_points(points(&[(500.0, 3.0), (900.0, 0.0)]));
        shown.click(RESET);
        let master = handle.master_equalizer();
        assert_eq!(master.choice, EqChoice::Points);
        assert!(master.points.is_empty());
        assert_eq!(shown.graph(), Some(EqCurve::default()), "the graph stays");
        assert_eq!(music(&shown.setup).equalizer_points, own, "not Music's");

        shown.press("space");
        let one = handle.master_equalizer().points;
        assert_eq!(one.0.iter().flatten().count(), 1);
        shown.click(TO_SLIDERS);
        assert_eq!(shown.sliders().map(|db| db as i64), curve);
        shown.click(RESET);
        assert_eq!(shown.sliders(), [0.0; BANDS]);
        assert_eq!(handle.master_equalizer().points, one, "only the sliders");
    }

    #[gpui::test]
    fn the_masters_row_is_as_high_as_the_mixer_counts_in_both_modes(cx: &mut TestAppContext) {
        let ten: Vec<_> = (1..=BANDS).map(|at| (150.0 * at as f32, 3.0)).collect();
        let sets = [points(&[]), points(&[(500.0, 3.0)]), points(&ten)];
        for (name, width) in [("au-eq-m-high-w", WIDE), ("au-eq-m-high-n", NARROW)] {
            let mut shown = Shown::master(name, width, cx);
            shown.open(None);
            let closed = shown.counted();
            shown.open_master();
            for set in sets {
                shown.set_master_points(set);
                for (id, mode) in [(TO_POINTS, EqMode::Points), (TO_SLIDERS, EqMode::Sliders)] {
                    shown.click(id);
                    let at = format!("{mode:?} at {width}, {set:?}");
                    assert_eq!(shown.graph().is_some(), mode == EqMode::Points, "{at}");
                    let line = LINE_HEIGHT + logic::ROW_PART_GAP;
                    assert_eq!(shown.line_space(), line, "{at}");
                    let own = logic::switched_equalizer_row_height(mode, master_eq_cells(0), width);
                    assert_eq!(shown.row_height(), own + line, "{at}");
                    let gap = toolcrab_ui::tokens::GAP;
                    assert_eq!(shown.counted() - closed, own + line + gap, "{at}");
                    let row = shown.cx.debug_bounds("equalizer-row").expect("the row");
                    let switch = shown.cx.debug_bounds(TO_POINTS).expect("the switch");
                    assert_eq!(f32::from(row.right() - switch.right()), logic::ROW_PADDING);
                }
            }
        }
    }

    #[gpui::test]
    fn the_masters_graph_and_an_apps_graph_take_turns(cx: &mut TestAppContext) {
        let mut shown = Shown::new("au-eq-m-turns", WIDE, cx);
        let handle = shown.setup.handle.clone();
        handle.set_master_equalizer_on(true);
        let (own, master) = (points(&[(1000.0, 3.0)]), points(&[(300.0, 4.0)]));
        shown.set_points(own);
        shown.set_master_points(master);
        let (target, first) = shown.graph_of().expect("Music's graph");
        assert_eq!(target, EqTarget::App(MUSIC.into()));

        shown.open_master();
        let (target, second) = shown.graph_of().expect("the master's graph");
        assert_eq!(target, EqTarget::Master);
        assert_ne!(second, first);
        assert_eq!(shown.graph(), Some(master.curve()));
        let rows = |shown: &mut Shown| {
            shown.model.read_with(shown.cx, |model, _| {
                let master = model.master_equalizer_shown(model.master_rows(false));
                (master, model.app_equalizer_shown().is_some())
            })
        };
        assert_eq!(rows(&mut shown), (true, false), "Music's row closed");
        let (x, y) = shown.handle(0);
        shown.down((x, y));
        shown.drag((x, y - 20.0));
        shown.up((x, y - 20.0));
        let moved = handle.master_equalizer().points;
        assert_ne!(moved, master);
        assert_eq!(music(&shown.setup).equalizer_points, own);

        shown.model.update(shown.cx, |model, cx| {
            model.toggle_extra(row_of(MUSIC), cx);
        });
        shown.draw();
        assert_eq!(rows(&mut shown), (false, true), "the master's row closed");
        assert_eq!(shown.graph(), Some(own.curve()));
        let (x, y) = shown.handle(0);
        shown.down((x, y));
        shown.drag((x, y - 20.0));
        shown.up((x, y - 20.0));
        assert_ne!(music(&shown.setup).equalizer_points, own);
        assert_eq!(handle.master_equalizer().points, moved);
    }

    #[gpui::test]
    fn a_tap_that_fails_leaves_the_masters_points_and_marks_the_app(cx: &mut TestAppContext) {
        let mut shown = Shown::master("au-eq-m-fail", WIDE, cx);
        let handle = shown.setup.handle.clone();
        let before = points(&[(500.0, 0.0)]);
        shown.set_master_points(before);
        shown.setup.source.fail_taps(Some(TapError::Refused {
            step: "create the tap",
            status: 1,
        }));
        let (x, y) = shown.handle(0);
        shown.down((x, y));
        shown.drag((x, y - 30.0));
        shown.up((x, y - 30.0));
        let set = handle.master_equalizer().points;
        assert_ne!(set, before);
        wait_until("failure", || music(&shown.setup).tap_error.is_some());
        shown.sync();
        assert_eq!(handle.master_equalizer().points, set);
        assert_eq!(
            shown.graph(),
            Some(set.curve()),
            "what the master is set to"
        );
        let reason = logic::reason_label(&music(&shown.setup)).expect("the app's row says why");
        assert!(
            reason.starts_with("macOS refused the audio tap;"),
            "{reason}"
        );
        assert!(shown.drawn(TO_SLIDERS), "the row stays");
    }

    #[gpui::test]
    fn the_keyboard_reaches_the_masters_switch_and_moves_its_point(cx: &mut TestAppContext) {
        let mut shown = Shown::master("au-eq-m-keys", WIDE, cx);
        let handle = shown.setup.handle.clone();
        let before = points(&[(1000.0, 3.0)]);
        shown.set_master_points(before);
        let mut stops = 0;
        while handle.master_equalizer().points == before {
            stops += 1;
            assert!(stops < 100, "the point has no Tab stop");
            shown.cx.update(|window, cx| window.focus_next(cx));
            shown.press("up");
        }
        let moved = points(&[(1000.0, 3.5)]);
        assert_eq!(shown.graph(), Some(moved.curve()));
        for _ in 0..master_eq_cells(0) + 2 {
            shown.cx.update(|window, cx| window.focus_prev(cx));
        }
        shown.press("space");
        assert_eq!(shown.graph(), None, "Sliders");
        shown.cx.update(|window, cx| window.focus_next(cx));
        shown.press("enter");
        assert_eq!(shown.graph(), Some(moved.curve()), "Points");
        assert_eq!(handle.master_equalizer().points, moved);
    }

    /// A mixer in the smallest main window.
    const SMALLEST: f32 =
        tokens::WINDOW_MIN_WIDTH - tokens::WINDOW_SIDEBAR - 2.0 * tokens::WINDOW_PADDING;
    const BROWSER: &str = "com.example.Browser";

    impl Shown<'_> {
        /// `Shown::new` with the master turned on and `strip` selected in strips.
        fn strip<'a>(name: &str, width: f32, strip: &str, cx: &'a mut TestAppContext) -> Shown<'a> {
            let mut shown = Shown::new(name, width, cx);
            shown.setup.handle.set_master_equalizer_on(true);
            shown.lay_out(MixerLayout::Strips);
            shown.select(Some(strip));
            shown.sync();
            shown
        }

        fn lay_out(&mut self, layout: MixerLayout) {
            self.model.update(self.cx, |model, cx| {
                model.layout = layout;
                cx.notify();
            });
            self.draw();
        }

        /// Selects `strip` from outside the mixer.
        fn select(&mut self, strip: Option<&str>) {
            self.model.update(self.cx, |model, cx| {
                model.set_strip_selected(strip.map(str::to_string), cx)
            });
            self.draw();
        }

        /// Presses the name of `strip`.
        fn toggle(&mut self, strip: &str) {
            self.section.update(self.cx, |section, cx| {
                section.change_strip(logic::StripChange::Toggle(strip.into()), cx)
            });
            self.draw();
        }

        fn selected(&mut self) -> Option<String> {
            let section = self.section.clone();
            section.read_with(self.cx, |section, cx| {
                section.model.read(cx).shown_strip(&section.order)
            })
        }

        /// What `strip` is set to and the points stored for it.
        fn choice(&self, strip: &str) -> (Option<EqChoice>, EqPoints) {
            let handle = &self.setup.handle;
            if strip == logic::SPEAKERS_STRIP {
                let master = handle.master_equalizer();
                return (Some(master.choice), master.points);
            }
            let apps = handle.apps();
            let app = apps.iter().find(|app| row_key(app) == strip).expect(strip);
            let id = app.key().expect("its id");
            (app.equalizer_own, handle.kept_equalizer_points(&id))
        }

        fn set_strip_points(&mut self, strip: &str, set: EqPoints) {
            if strip == logic::SPEAKERS_STRIP {
                self.set_master_points(set);
            } else {
                let handle = &self.setup.handle;
                handle.set_equalizer_points(strip, set).unwrap();
                self.sync();
            }
        }

        fn saved_strip(&self, strip: &str) -> Option<EqPoints> {
            if strip == logic::SPEAKERS_STRIP {
                return self.saved_master();
            }
            let file = saved_file(&self.setup.dir)?;
            serde_json::from_value(file["apps"][strip]["equalizer_points"].clone()).ok()
        }
    }

    #[gpui::test]
    fn the_strips_have_the_switch_of_the_rows(cx: &mut TestAppContext) {
        let mut shown = Shown::strip("au-eq-strips", WIDE, MUSIC, cx);
        let handle = shown.setup.handle.clone();
        let (own, master) = (points(&[(1000.0, 3.0)]), points(&[(300.0, 4.0)]));
        shown.set_points(own);
        shown.set_master_points(master);
        for on in [true, false, true] {
            handle.set_master_equalizer_on(on);
            for (strip, set, offered) in [(MUSIC, own, true), (logic::SPEAKERS_STRIP, master, on)] {
                shown.select(Some(strip));
                shown.sync();
                let at = format!("{strip}, master on: {on}");
                assert_eq!(shown.drawn("equalizer-row"), offered, "{at}");
                assert_eq!(shown.drawn(TO_POINTS), offered, "{at}");
                assert_eq!(shown.drawn(TO_SLIDERS), offered, "{at}");
                assert_eq!(shown.graph(), offered.then_some(set.curve()), "{at}");
            }
        }
        shown.select(None);
        assert!(!shown.drawn(TO_POINTS), "no strip, no panel");
        assert_eq!(shown.graph(), None);
    }

    #[gpui::test]
    fn without_an_app_equalizer_no_strip_has_the_switch(cx: &mut TestAppContext) {
        use toolcrab_platform::{Capability, Support};
        let file = r#"{"version":1,"apps":{},"master_equalizer":"points","master_equalizer_points":[{"hz":100,"db":3,"q":1,"kind":"peak"}]}"#;
        for (name, support) in [
            ("au-eq-s-absent", Support::Absent),
            ("au-eq-s-offered", Support::Available),
        ] {
            let offered = support == Support::Available;
            let capabilities = native_boost().with(Capability::AppEqualizer, support);
            let mut shown = Shown::of(saved_setup(name, file, capabilities), WIDE, cx);
            shown.setup.handle.set_master_equalizer_on(true);
            shown.lay_out(MixerLayout::Strips);
            for strip in [MUSIC, logic::SPEAKERS_STRIP] {
                shown.select(Some(strip));
                shown.sync();
                assert_eq!(shown.selected().as_deref(), Some(strip));
                assert_eq!(shown.drawn(TO_POINTS), offered, "{strip}");
                assert_eq!(shown.graph().is_some(), offered, "{strip}");
            }
        }
    }

    #[gpui::test]
    fn a_strips_switch_goes_to_the_points_and_back(cx: &mut TestAppContext) {
        let mut shown = Shown::strip("au-eq-s-switch", SMALLEST, MUSIC, cx);
        let handle = shown.setup.handle.clone();
        let mut curve = [0; BANDS];
        (curve[0], curve[9]) = (5, -3);
        handle.set_equalizer_bands(MUSIC, &curve).unwrap();
        handle.set_master_equalizer_bands(&curve).unwrap();
        for strip in [MUSIC, logic::SPEAKERS_STRIP] {
            shown.select(Some(strip));
            shown.sync();
            assert_eq!(shown.graph(), None, "{strip}: an own curve shows sliders");
            assert_eq!(shown.sliders().map(|db| db as i64), curve, "{strip}");

            shown.click(TO_POINTS);
            let (choice, set) = shown.choice(strip);
            assert_eq!(choice, Some(EqChoice::Points), "{strip}");
            let gains: Vec<_> = set.curve().bands.iter().flatten().map(|b| b.db).collect();
            assert_eq!(gains, [5.0, -3.0], "{strip}");
            assert_eq!(shown.graph(), Some(set.curve()), "{strip}");

            shown.click(TO_SLIDERS);
            assert_eq!(shown.graph(), None, "{strip}");
            assert_eq!(shown.choice(strip), (Some(EqChoice::Custom), set));
            assert_eq!(shown.sliders().map(|db| db as i64), curve, "{strip}");
        }
    }

    #[gpui::test]
    fn a_drag_in_a_strips_graph_plays_is_saved_and_reset_removes_the_points(
        cx: &mut TestAppContext,
    ) {
        let mut shown = Shown::strip("au-eq-s-drag", WIDE, MUSIC, cx);
        let source = shown.setup.source.clone();
        let before = points(&[(1000.0, 3.0), (100.0, -6.0)]);
        let strips = [MUSIC, logic::SPEAKERS_STRIP];
        for strip in strips {
            shown.set_strip_points(strip, before);
        }
        wait_until("taps", || source.tap_equalizers().len() == 3);
        for strip in strips {
            shown.select(Some(strip));
            wait_until("saved", || shown.saved_strip(strip) == Some(before));
            let (x, y) = shown.handle(1);
            shown.down((x, y));
            let mut last = before;
            for step in [1.0, 2.0] {
                shown.drag((x + 20.0 * step, y - 10.0 * step));
                let (_, set) = shown.choice(strip);
                assert_ne!(set, last, "{strip}");
                assert_eq!(shown.graph(), Some(set.curve()), "{strip}");
                let mut heard = source.tap_equalizers().into_iter();
                assert!(heard.any(|tap| tap.2 == set.curve()), "{strip}: at once");
                last = set;
            }
            assert_eq!(shown.saved_strip(strip), Some(before), "not saved yet");
            shown.up((x + 40.0, y - 20.0));
            wait_until("saved", || shown.saved_strip(strip) == Some(last));

            shown.click(RESET);
            let (choice, set) = shown.choice(strip);
            assert_eq!(choice, Some(EqChoice::Points), "{strip}");
            assert!(set.is_empty(), "{strip}");
            assert_eq!(shown.graph(), Some(EqCurve::default()), "the graph stays");
        }
    }

    #[gpui::test]
    fn the_strips_panel_is_as_high_as_the_mixer_counts_and_holds_the_controls(
        cx: &mut TestAppContext,
    ) {
        let ten: Vec<_> = (1..=BANDS).map(|at| (150.0 * at as f32, 3.0)).collect();
        let sets = [points(&[]), points(&[(500.0, 3.0)]), points(&ten)];
        let lines: [&[&'static str]; 3] = [
            &[ADD, REMOVE],
            &["eq-kind-peak", "eq-kind-low-shelf", "eq-kind-high-shelf"],
            &["eq-width"],
        ];
        for (name, width) in [
            ("au-eq-s-high-n", SMALLEST),
            ("au-eq-s-high-w", logic::PANEL_MAX_WIDTH),
            ("au-eq-s-high-c", 1200.0),
        ] {
            let mut shown = Shown::strip(name, width, MUSIC, cx);
            let panel = logic::panel_content_width(width);
            for (strip, cells) in [
                (MUSIC, app_eq_cells(0)),
                (logic::SPEAKERS_STRIP, master_eq_cells(0)),
            ] {
                shown.select(Some(strip));
                for (count, set) in [0, 1, BANDS].into_iter().zip(sets) {
                    shown.set_strip_points(strip, set);
                    for (id, mode) in [(TO_POINTS, EqMode::Points), (TO_SLIDERS, EqMode::Sliders)] {
                        shown.click(id);
                        let at = format!("{strip}, {mode:?} at {width}, {count} points");
                        assert_eq!(shown.graph().is_some(), mode == EqMode::Points, "{at}");
                        let own = logic::switched_equalizer_row_height(mode, cells, panel);
                        assert_eq!(shown.row_height(), own + shown.line_space(), "{at}");
                        let row = shown.cx.debug_bounds("equalizer-row").expect("the row");
                        assert_eq!(f32::from(row.bottom()), shown.counted(), "{at}");
                        assert_eq!(f32::from(row.size.width), panel, "{at}");
                        let switch = shown.cx.debug_bounds(TO_POINTS).expect("the switch");
                        assert_eq!(f32::from(row.right() - switch.right()), logic::ROW_PADDING);
                        if mode == EqMode::Sliders {
                            continue;
                        }
                        let mut above =
                            f32::from(row.bottom()) - shown.line_space() - GRAPH_BODY_HEIGHT
                                + graph::GRAPH_HEIGHT;
                        for line in lines {
                            let mut left = f32::from(row.left()) + logic::ROW_PADDING;
                            let mut bottom = above;
                            for id in line {
                                let control = shown.cx.debug_bounds(id).expect(id);
                                assert!(f32::from(control.top()) >= above, "{id}: {at}");
                                assert!(f32::from(control.left()) >= left - 0.5, "{id}: {at}");
                                left = f32::from(control.right());
                                bottom = bottom.max(f32::from(control.bottom()));
                            }
                            let end = f32::from(row.right()) - logic::ROW_PADDING;
                            assert!(left <= end + 0.5, "{line:?}: {at}");
                            above = bottom;
                        }
                        let end = f32::from(row.bottom()) - shown.line_space();
                        assert!(above <= end, "{at}");
                    }
                }
            }
        }
    }

    #[gpui::test]
    fn the_graph_follows_the_selected_strip(cx: &mut TestAppContext) {
        let mut shown = Shown::strip("au-eq-s-follow", WIDE, MUSIC, cx);
        let sets = [
            (MUSIC, points(&[(1000.0, 3.0)])),
            (BROWSER, points(&[(200.0, -4.0), (4000.0, 2.0)])),
            (logic::SPEAKERS_STRIP, points(&[(300.0, 4.0)])),
        ];
        for (strip, set) in sets {
            shown.set_strip_points(strip, set);
        }
        let old_apps = shown.setup.handle.apps();
        let mut views = Vec::new();
        for (strip, set) in sets {
            if shown.selected().as_deref() != Some(strip) {
                shown.toggle(strip);
            }
            let (target, view) = shown.graph_of().expect(strip);
            assert_eq!(target, EqTarget::of_strip(strip));
            assert!(!views.contains(&view), "{strip}: a graph of its own");
            views.push(view);
            assert_eq!(shown.graph(), Some(set.curve()), "{strip}");
        }

        shown.toggle(MUSIC);
        let (x, y) = shown.handle(0);
        shown.down((x, y));
        shown.drag((x, y - 20.0));
        shown.up((x, y - 20.0));
        let (_, moved) = shown.choice(MUSIC);
        assert_ne!(moved, sets[0].1);
        shown.toggle(BROWSER);
        shown.model.update(shown.cx, |model, cx| {
            model.apps = old_apps;
            cx.notify();
        });
        shown.draw();
        assert_eq!(shown.graph(), Some(sets[1].1.curve()), "not Music's");
        shown.toggle(MUSIC);
        shown.sync();
        assert_eq!(shown.graph(), Some(moved.curve()));
        assert_eq!(shown.choice(MUSIC).1, moved, "nothing brings them back");
        for (strip, set) in &sets[1..] {
            assert_eq!(shown.choice(strip).1, *set, "{strip}");
        }
    }

    #[gpui::test]
    fn another_strip_selected_during_a_drag_ends_it(cx: &mut TestAppContext) {
        let mut shown = Shown::strip("au-eq-s-held", WIDE, MUSIC, cx);
        let before = points(&[(1000.0, 3.0)]);
        // At the same place, so the pointer holds this handle too if the drag went on.
        for strip in [MUSIC, BROWSER, logic::SPEAKERS_STRIP] {
            shown.set_strip_points(strip, before);
        }
        for (from, to) in [(MUSIC, BROWSER), (BROWSER, logic::SPEAKERS_STRIP)] {
            shown.select(Some(from));
            let (x, y) = shown.handle(0);
            shown.down((x, y));
            shown.drag((x, y - 20.0));
            let (_, moved) = shown.choice(from);
            assert_ne!(moved, before, "{from}");
            shown.toggle(to);
            assert_eq!(shown.selected().as_deref(), Some(from), "refused by hand");

            shown.select(Some(to));
            assert_eq!(shown.graph(), Some(before.curve()), "{to}");
            shown.drag((x + 30.0, y - 40.0));
            shown.up((x + 30.0, y - 40.0));
            assert_eq!(shown.choice(to).1, before, "{to} hears nothing of it");
            assert_eq!(shown.graph(), Some(before.curve()), "{to}");
            assert_eq!(shown.choice(from).1, moved, "{from} keeps what was heard");
            wait_until("saved", || shown.saved_strip(from) == Some(moved));

            shown.toggle(from);
            assert_eq!(shown.selected().as_deref(), Some(from), "free again");
            assert_eq!(shown.graph(), Some(moved.curve()));
            shown.drag((x, y));
            assert_eq!(shown.choice(from).1, moved, "nothing is held");
        }

        let (_, before) = shown.choice(BROWSER);
        shown.select(Some(BROWSER));
        let (x, y) = shown.handle(0);
        shown.down((x, y));
        shown.drag((x, y + 20.0));
        let (_, moved) = shown.choice(BROWSER);
        assert_ne!(moved, before);
        shown.select(None);
        assert_eq!(shown.graph(), None);
        shown.drag((x, y + 40.0));
        shown.up((x, y + 40.0));
        shown.toggle(BROWSER);
        assert_eq!(shown.graph(), Some(moved.curve()), "no press is stuck");
    }

    impl Shown<'_> {
        /// The mixer drawn at `presentation` with `layout` in the settings.
        fn show_as(&mut self, layout: MixerLayout, presentation: Presentation) {
            self.section.update(self.cx, |section, cx| {
                section.presentation = presentation;
                cx.notify();
            });
            self.lay_out(layout);
        }

        /// The place on the width slider at `share` of its box.
        fn width_place(&mut self, share: f32) -> (f32, f32) {
            let slider = self.cx.debug_bounds("eq-width").expect("the slider");
            let at = slider.left() + slider.size.width * share;
            (f32::from(at), f32::from(slider.center().y))
        }
    }

    #[gpui::test]
    fn a_layout_change_during_a_drag_ends_it(cx: &mut TestAppContext) {
        let mut shown = Shown::strip("au-eq-layout-held", WIDE, MUSIC, cx);
        shown.model.update(shown.cx, |model, cx| {
            model.set_device_controls_open(true, cx);
        });
        let rows = (MixerLayout::Rows, Presentation::Window);
        let strips = (MixerLayout::Strips, Presentation::Window);
        let popover = (MixerLayout::Strips, Presentation::Popover);
        let before = points(&[(1000.0, 3.0), (100.0, -6.0)]);
        for (strip, row) in [
            (MUSIC, row_of(MUSIC)),
            (logic::SPEAKERS_STRIP, ExtraRow::MasterEqualizer),
        ] {
            shown.select(Some(strip));
            shown.open(Some(row));
            for (from, to) in [
                (rows, strips),
                (strips, rows),
                (popover, strips),
                (strips, popover),
            ] {
                for grip in ["point", "width"] {
                    let at = format!("{strip}, {from:?} to {to:?}, {grip}");
                    shown.show_as(from.0, from.1);
                    shown.put_back(strip, before);
                    shown.pick(0);
                    let ((x, y), (to_x, to_y)) = if grip == "point" {
                        let (x, y) = shown.handle(0);
                        ((x, y), (x, y - 20.0))
                    } else {
                        (shown.width_place(0.3), shown.width_place(0.5))
                    };
                    shown.down((x, y));
                    shown.drag((to_x, to_y));
                    let (_, heard) = shown.choice(strip);
                    assert_ne!(heard, before, "{at}");

                    shown.show_as(to.0, to.1);
                    assert_eq!(shown.graph(), Some(heard.curve()), "{at}");
                    for step in [10.0, 40.0] {
                        shown.drag((to_x + step, to_y - step));
                        assert_eq!(shown.graph(), Some(heard.curve()), "{at}: {step}");
                        assert_eq!(shown.choice(strip).1, heard, "{at}: {step}");
                    }
                    shown.up((to_x + 40.0, to_y - 40.0));
                    assert_eq!(shown.choice(strip).1, heard, "{at}: the release");
                    wait_until("saved", || shown.saved_strip(strip) == Some(heard));

                    let (x, y) = shown.handle(0);
                    shown.down((x, y));
                    shown.drag((x, y + 20.0));
                    shown.up((x, y + 20.0));
                    let (_, next) = shown.choice(strip);
                    assert_ne!(next, heard, "{at}: a new drag");
                    shown.drag((x, y));
                    assert_eq!(shown.choice(strip).1, next, "{at}: released");
                }
            }
        }
        shown.show_as(strips.0, strips.1);
        shown.toggle(BROWSER);
        assert_eq!(shown.selected().as_deref(), Some(BROWSER), "no stuck press");
    }

    #[gpui::test]
    fn a_layout_change_during_a_press_shows_what_came_from_outside(cx: &mut TestAppContext) {
        let mut shown = Shown::strip("au-eq-layout-press", WIDE, MUSIC, cx);
        shown.open(Some(row_of(MUSIC)));
        shown.put_back(MUSIC, points(&[(1000.0, 3.0)]));
        let at = shown.handle(0);
        shown.down(at);
        let outside = points(&[(1000.0, -5.0)]);
        shown.set_strip_points(MUSIC, outside);
        assert_ne!(shown.graph(), Some(outside.curve()), "held");
        shown.lay_out(MixerLayout::Strips);
        assert_ne!(shown.graph(), Some(outside.curve()), "still held");
        shown.lay_out(MixerLayout::Rows);
        assert_eq!(shown.graph(), Some(outside.curve()));
        shown.drag((at.0 + 30.0, at.1));
        shown.up((at.0 + 30.0, at.1));
        assert_eq!(shown.choice(MUSIC).1, outside, "nothing was changed");
    }

    impl Shown<'_> {
        fn place_page(&mut self, change: impl FnOnce(&mut Page)) {
            self.page.update(self.cx, |page, cx| {
                change(page);
                cx.notify();
            });
            self.draw();
            // The mixer measures its width as it is drawn.
            self.draw();
        }
    }

    /// What happens to the graph on screen while the mouse holds something in it.
    #[derive(Copy, Clone, PartialEq, Debug)]
    enum Shift {
        Nothing,
        Down,
        Up,
        Right,
        Narrower,
        Wider,
    }

    impl Shift {
        const ALL: [Self; 6] = [
            Self::Nothing,
            Self::Down,
            Self::Up,
            Self::Right,
            Self::Narrower,
            Self::Wider,
        ];

        fn sideways(self) -> bool {
            matches!(self, Self::Right | Self::Narrower | Self::Wider)
        }

        fn apply(self, page: &mut Page) {
            match self {
                Self::Nothing => {}
                Self::Down => page.above += 60.0,
                Self::Up => page.above -= 60.0,
                Self::Right => page.left += 60.0,
                Self::Narrower => page.width -= 60.0,
                Self::Wider => page.width += 60.0,
            }
        }
    }

    #[gpui::test]
    fn a_graph_that_moves_under_a_drag_does_not_move_the_held_point(cx: &mut TestAppContext) {
        let before = points(&[(1000.0, 3.0), (100.0, -6.0)]);
        for place in PLACES {
            let (mut shown, of) = Shown::at_place("au-eq-moved", place, before, cx);
            for moved_after in [1, 0] {
                let mut unmoved = Vec::new();
                for shift in Shift::ALL {
                    let at = format!("{place}, {shift:?} after {moved_after}");
                    shown.place_page(|page| {
                        (page.above, page.left, page.width) = (100.0, 0.0, WIDE);
                    });
                    shown.put_back(of, before);
                    let start = shown.handle(0);
                    shown.down(start);
                    let mut heard = Vec::new();
                    for (step, by) in [(0.0, -14.0), (0.0, -14.0), (25.0, 10.0), (-40.0, 30.0)]
                        .into_iter()
                        .enumerate()
                    {
                        if step == moved_after {
                            let held = shown.handle(0);
                            shown.place_page(|page| shift.apply(page));
                            let stays = shown.handle(0) == held;
                            assert_eq!(stays, shift == Shift::Nothing, "{at}");
                        }
                        shown.drag((start.0 + by.0, start.1 + by.1));
                        assert_eq!(shown.graph(), Some(shown.choice(of).1.curve()), "{at}");
                        heard.push(shown.choice(of).1);
                    }
                    assert_eq!(heard[0], heard[1], "{at}: the mouse stood still");
                    assert!(heard[0] != before && heard[2] != heard[1] && heard[3] != heard[2]);
                    if shift == Shift::Nothing {
                        unmoved = heard.clone();
                    }
                    assert_eq!(heard, unmoved, "{at}");
                    let end = (start.0 - 40.0, start.1 + 30.0);
                    shown.up(end);
                    shown.drag(start);
                    assert_eq!(shown.choice(of).1, heard[3], "{at}: released");
                    wait_until("saved", || shown.saved_strip(of) == Some(heard[3]));

                    let (x, y) = shown.handle(0);
                    shown.down((x, y));
                    shown.drag((x, y));
                    assert_eq!(shown.choice(of).1, heard[3], "{at}: no jump");
                    shown.drag((x, y - 20.0));
                    shown.up((x, y - 20.0));
                    assert_ne!(shown.choice(of).1, heard[3], "{at}: a new drag");
                }
            }
        }
    }

    #[gpui::test]
    fn a_row_that_comes_above_the_graph_does_not_move_the_held_point(cx: &mut TestAppContext) {
        let before = points(&[(1000.0, 3.0)]);
        let (mut shown, of) = Shown::at_place("au-eq-row-above", "app", before, cx);
        let (_, _, order) = shown.arranged();
        let with_music = |at: usize| {
            let mut order: Vec<_> = order.iter().filter(|key| *key != MUSIC).cloned().collect();
            order.insert(at, MUSIC.into());
            order
        };
        for (from, to) in [(0, 1), (1, 0)] {
            let place = |shown: &mut Shown, at| {
                shown
                    .model
                    .update(shown.cx, |model, cx| model.reorder(&with_music(at), cx));
                shown.draw();
            };
            place(&mut shown, from);
            shown.put_back(of, before);
            let (x, y) = shown.handle(0);
            shown.down((x, y));
            shown.drag((x, y - 14.0));
            let (_, heard) = shown.choice(of);
            assert_ne!(heard, before);
            let held = shown.handle(0).1;
            place(&mut shown, to);
            assert_eq!(shown.handle(0).1 > held, to > from, "the row is above");
            shown.drag((x, y - 14.0));
            assert_eq!(shown.choice(of).1, heard, "{from} to {to}");
            shown.drag((x, y));
            assert_eq!(shown.choice(of).1, before, "{from} to {to}: goes on");
            shown.up((x, y));
        }
    }

    #[gpui::test]
    fn a_drag_through_0_db_goes_on_in_a_page_scrolled_to_its_end(cx: &mut TestAppContext) {
        for place in ["app", "strip"] {
            let before = points(&[(1000.0, 2.0)]);
            let (mut shown, of) = Shown::at_place("au-eq-scrolled", place, before, cx);
            shown.setup.handle.set_master_equalizer_on(false);
            shown.sync();
            shown.place_page(|page| page.height = 350.0);
            shown.section.update(shown.cx, |section, cx| {
                section.scroll.scroll_to_bottom();
                section.page_scroll.scroll_to_bottom();
                cx.notify();
            });
            shown.draw();
            shown.draw();
            let (x, y) = shown.handle(0);
            shown.down((x, y));
            let (mut last, mut lines) = (2.0, Vec::new());
            for step in 1..=14 {
                shown.drag((x, y + 2.0 * step as f32));
                let db = shown.choice(of).1.curve().bands[0].expect("a point").db;
                assert!(db <= last && last - db <= 1.0, "{place}: {last} to {db}");
                last = db;
                lines.push(shown.line_space() > 0.0);
            }
            assert!(last < 0.0, "{place}: past 0 dB, at {last}");
            lines.dedup();
            assert_eq!(lines, [true, false, true], "the state line moved the graph");
            shown.up((x, y + 28.0));
        }
    }

    #[gpui::test]
    fn the_width_slider_that_moves_sideways_under_a_drag_ends_it(cx: &mut TestAppContext) {
        let before = points(&[(1000.0, 3.0), (100.0, -6.0)]);
        for place in PLACES {
            let (mut shown, of) = Shown::at_place("au-eq-width-moved", place, before, cx);
            for moved in [true, false] {
                let mut unmoved = None;
                for shift in Shift::ALL {
                    let at = format!("{place}, {shift:?}, moved {moved}");
                    shown.place_page(|page| {
                        (page.above, page.left, page.width) = (100.0, 0.0, WIDE);
                    });
                    shown.put_back(of, before);
                    shown.pick(0);
                    let (start, next) = (shown.width_place(0.3), shown.width_place(0.5));
                    let last = shown.width_place(0.7);
                    shown.down(start);
                    if moved {
                        shown.drag(next);
                    }
                    let (_, heard) = shown.choice(of);
                    assert_ne!(heard, before, "{at}: a press alone sets a width");
                    shown.place_page(|page| shift.apply(page));
                    for to in [next, last] {
                        shown.drag(to);
                        if shift.sideways() {
                            assert_eq!(shown.choice(of).1, heard, "{at}: ended");
                            assert_eq!(shown.graph(), Some(heard.curve()), "{at}");
                        }
                    }
                    let (_, end) = shown.choice(of);
                    if !shift.sideways() {
                        assert_ne!(end, heard, "{at}: goes on");
                        assert_eq!(end, *unmoved.get_or_insert(end), "{at}");
                    }
                    shown.up(last);
                    assert_eq!(shown.choice(of).1, end, "{at}: the release");
                    wait_until("saved", || shown.saved_strip(of) == Some(end));

                    let (from, to) = (shown.width_place(0.6), shown.width_place(0.2));
                    shown.down(from);
                    shown.drag(to);
                    shown.up(to);
                    let (_, dragged) = shown.choice(of);
                    assert_ne!(dragged, end, "{at}: a new drag");
                    shown.drag(from);
                    assert_eq!(shown.choice(of).1, dragged, "{at}: released");
                }
            }
        }
    }

    #[gpui::test]
    fn the_layout_changes_no_mode_and_no_points(cx: &mut TestAppContext) {
        let mut shown = Shown::strip("au-eq-s-layout", WIDE, MUSIC, cx);
        let source = shown.setup.source.clone();
        let sets = [
            (MUSIC, row_of(MUSIC), points(&[(1000.0, 3.0)])),
            (
                logic::SPEAKERS_STRIP,
                ExtraRow::MasterEqualizer,
                points(&[(300.0, 4.0)]),
            ),
        ];
        shown.model.update(shown.cx, |model, cx| {
            model.set_device_controls_open(true, cx);
        });
        for (strip, _, set) in &sets {
            shown.set_strip_points(strip, *set);
            wait_until("saved", || shown.saved_strip(strip) == Some(*set));
        }
        wait_until("taps", || source.tap_equalizers().len() == 3);
        let state = |shown: &Shown| {
            (
                saved_file(&shown.setup.dir),
                source.tap_equalizers(),
                [MUSIC, logic::SPEAKERS_STRIP].map(|strip| shown.choice(strip)),
            )
        };
        let before = state(&shown);
        for (strip, row, set) in sets {
            shown.select(Some(strip));
            shown.open(Some(row));
            for layout in [MixerLayout::Rows, MixerLayout::Strips, MixerLayout::Rows] {
                shown.lay_out(layout);
                shown.sync();
                assert_eq!(shown.graph(), Some(set.curve()), "{strip}, {layout:?}");
                assert!(shown.drawn(TO_SLIDERS));
            }
            shown.lay_out(MixerLayout::Strips);
            for at in [Presentation::Popover, Presentation::Island] {
                shown.section.update(shown.cx, |section, cx| {
                    section.presentation = at;
                    cx.notify();
                });
                shown.draw();
                let strips = shown
                    .section
                    .read_with(shown.cx, |section, cx| section.strips(cx));
                assert_eq!(strips, at == Presentation::Island);
                assert_eq!(shown.graph(), Some(set.curve()), "{strip}, {at:?}");
            }
        }
        no_save_due(&shown.setup);
        assert_eq!(state(&shown), before);
    }

    #[gpui::test]
    fn the_keyboard_reaches_a_strips_switch_and_its_arrows_stay_with_the_point(
        cx: &mut TestAppContext,
    ) {
        let mut shown = Shown::strip("au-eq-s-keys", WIDE, BROWSER, cx);
        let before = points(&[(1000.0, 3.0)]);
        shown.set_strip_points(BROWSER, before);
        let state = |shown: &mut Shown| {
            let apps = shown.setup.handle.apps();
            let volumes: Vec<_> = apps.iter().map(|app| app.volume).collect();
            (volumes, shown.selected())
        };
        let mut stops = 0;
        let mut around = state(&mut shown);
        while shown.choice(BROWSER).1 == before {
            stops += 1;
            assert!(stops < 100, "the point has no Tab stop");
            around = state(&mut shown);
            shown.cx.update(|window, cx| window.focus_next(cx));
            shown.press("up");
        }
        let up = points(&[(1000.0, 3.5)]);
        assert_eq!(shown.choice(BROWSER).1, up);
        shown.press("right");
        let (_, moved) = shown.choice(BROWSER);
        assert_ne!(moved, up);
        assert_eq!(state(&mut shown), around, "no strip and no volume moved");
        assert_eq!(shown.graph(), Some(moved.curve()));

        for _ in 0..app_eq_cells(0) + 2 {
            shown.cx.update(|window, cx| window.focus_prev(cx));
        }
        shown.press("space");
        assert_eq!(shown.graph(), None, "Sliders");
        shown.cx.update(|window, cx| window.focus_next(cx));
        shown.press("enter");
        assert_eq!(shown.graph(), Some(moved.curve()), "Points");
        assert_eq!(state(&mut shown), around);
    }

    #[gpui::test]
    fn a_tap_that_fails_in_a_strip_puts_the_apps_points_back(cx: &mut TestAppContext) {
        let mut shown = Shown::strip("au-eq-s-fail", WIDE, MUSIC, cx);
        let before = points(&[(500.0, 0.0)]);
        shown.set_points(before);
        shown.setup.source.fail_taps(Some(TapError::Refused {
            step: "create the tap",
            status: 1,
        }));
        let (x, y) = shown.handle(0);
        shown.down((x, y));
        shown.drag((x, y - 30.0));
        assert!(shown.graph() != Some(before.curve()));
        shown.up((x, y - 30.0));
        wait_until("failure", || music(&shown.setup).tap_error.is_some());
        shown.sync();
        assert_eq!(shown.graph(), Some(before.curve()));
        assert!(shown.drawn(TO_SLIDERS), "the panel stays");
    }

    /// Where a graph stands: an app's row, the master's row, an app's strip.
    const PLACES: [&str; 3] = ["app", "master", "strip"];

    impl Shown<'_> {
        /// The graph of `set` at `place`, with Music at 40 % as the row or strip the mixer's keys
        /// act on; and the strip key of the equalizer (`choice`).
        fn at_place<'a>(
            name: &str,
            place: &str,
            set: EqPoints,
            cx: &'a mut TestAppContext,
        ) -> (Shown<'a>, &'static str) {
            let name = format!("{name}-{place}");
            let (mut shown, of) = match place {
                "app" => (Shown::new(&name, WIDE, cx), MUSIC),
                "master" => (Shown::master(&name, WIDE, cx), logic::SPEAKERS_STRIP),
                _ => (Shown::strip(&name, WIDE, MUSIC, cx), MUSIC),
            };
            shown.setup.handle.set_volume(MUSIC, 40).unwrap();
            shown.set_strip_points(of, set);
            shown.section.update(shown.cx, |section, cx| {
                section.selected = Some(MUSIC.into());
                cx.notify();
            });
            shown.draw();
            assert_eq!(shown.graph(), Some(set.curve()), "{place}");
            (shown, of)
        }

        fn tab(&mut self) {
            self.cx.update(|window, cx| window.focus_next(cx));
            self.draw();
        }

        /// Shows `set` in the graph whatever was done there a moment ago.
        fn put_back(&mut self, of: &str, set: EqPoints) {
            self.section
                .update(self.cx, |section, _| section.forget_sent_points());
            self.set_strip_points(of, set);
            assert_eq!(self.graph(), Some(set.curve()));
        }
    }

    #[gpui::test]
    fn backspace_in_an_equalizer_never_resets_the_volume(cx: &mut TestAppContext) {
        for place in PLACES {
            let before = points(&[(1000.0, 3.0)]);
            let (mut shown, of) = Shown::at_place("au-eq-backspace", place, before, cx);
            shown.pick(0);
            for (stop, key) in [
                (ADD, ""),
                (REMOVE, ""),
                ("peak", ""),
                (LOW_SHELF, "space"),
                ("high shelf", ""),
                ("width", "right"),
            ] {
                shown.tab();
                let at = format!("{place}, {stop}");
                let set = shown.choice(of).1;
                shown.press("backspace");
                assert_eq!(music(&shown.setup).volume, 40, "{at}");
                assert_eq!(shown.choice(of).1, set, "{at}");
                if key.is_empty() {
                    continue;
                }
                shown.press(key);
                let changed = shown.choice(of).1;
                assert_ne!(changed, set, "{at} has the focus");
                assert_eq!(music(&shown.setup).volume, 40, "{at}");
            }

            shown.pick(0);
            for _ in 0..2 {
                shown.cx.update(|window, cx| window.focus_prev(cx));
                shown.press("backspace");
                assert_eq!(music(&shown.setup).volume, 40, "{place}, above");
            }

            shown.section.update_in(shown.cx, |section, window, cx| {
                window.focus(&section.focus, cx)
            });
            shown.draw();
            shown.press("backspace");
            assert_eq!(music(&shown.setup).volume, 100, "{place}: the mixer's key");
        }
    }

    /// The volume and the mute of every app.
    fn sound(setup: &Setup) -> Vec<(u16, bool)> {
        let apps = setup.handle.apps();
        apps.iter().map(|app| (app.volume, app.muted)).collect()
    }

    #[gpui::test]
    fn no_volume_key_of_the_mixer_works_inside_an_equalizer(cx: &mut TestAppContext) {
        const ARROWS: [&str; 4] = ["left", "right", "shift-left", "shift-right"];
        const STRIP_ARROWS: [&str; 4] = ["down", "up", "shift-down", "shift-up"];
        for place in PLACES {
            let before = points(&[(1000.0, 3.0)]);
            let (mut shown, of) = Shown::at_place("au-eq-volume-keys", place, before, cx);
            let arrows = if place == "strip" {
                STRIP_ARROWS
            } else {
                ARROWS
            };
            let keys = || ["m", "r", "backspace"].into_iter().chain(arrows);
            let heard = sound(&shown.setup);
            assert_eq!(music(&shown.setup).volume, 40, "{place}");

            for key in keys() {
                let at = format!("{place}, {key}");
                shown.put_back(of, before);
                shown.pick(0);
                shown.press(key);
                assert_eq!(sound(&shown.setup), heard, "{at} on a point");
                let moved = shown.choice(of).1 != before;
                assert_eq!(moved, !["m", "r"].contains(&key), "{at}: the point's own");

                shown.put_back(of, before);
                shown.pick(0);
                shown.press("enter");
                shown.press(key);
                assert_eq!(sound(&shown.setup), heard, "{at} on a kind button");
                assert_eq!(shown.choice(of).1, before, "{at} on a kind button");
                shown.press("escape");
                shown.press("up");
                assert_ne!(shown.choice(of).1, before, "{at}: the focus was there");
            }

            shown.put_back(of, before);
            shown.pick(0);
            for _ in 0..4 {
                shown.cx.update(|window, cx| window.focus_prev(cx));
            }
            shown.section.update(shown.cx, |section, cx| {
                let target = section.eq_target(cx).expect("an equalizer");
                section.switch_eq_mode(&target, EqMode::Sliders, cx);
            });
            shown.sync();
            assert_eq!(shown.graph(), None, "{place}");
            let choice = shown.choice(of).0;
            for key in keys() {
                shown.press(key);
                assert_eq!(sound(&shown.setup), heard, "{place}, {key}: Sliders");
            }
            shown.press("space");
            assert_ne!(
                shown.choice(of).0,
                choice,
                "{place}: the focus was on a chip"
            );

            for key in keys() {
                shown.setup.handle.set_volume(MUSIC, 40).unwrap();
                shown.sync();
                shown.section.update_in(shown.cx, |section, window, cx| {
                    window.focus(&section.focus, cx)
                });
                shown.draw();
                shown.press(key);
                assert_ne!(
                    sound(&shown.setup),
                    heard,
                    "{place}, {key}: the mixer's key"
                );
                if key == "m" {
                    shown.press(key);
                }
            }
        }
    }

    /// How a graph leaves the window.
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Leaves {
        Sliders,
        Closed,
        AppGone,
    }

    impl Shown<'_> {
        fn leave(&mut self, how: Leaves, of: &str) {
            match how {
                Leaves::Sliders => self.click(TO_SLIDERS),
                Leaves::Closed if self.section.read_with(self.cx, |this, cx| this.strips(cx)) => {
                    self.toggle(of)
                }
                Leaves::Closed => self.open(None),
                Leaves::AppGone => {
                    let without_music = scene().into_iter().filter(|process| process.pid.0 != 200);
                    let source = self.setup.source.clone();
                    source.emit(without_music.collect(), Some("speakers"));
                    let handle = self.setup.handle.clone();
                    wait_until("gone", || {
                        handle.apps().iter().all(|app| app.name != "Music")
                    });
                    self.sync();
                }
            }
            assert_eq!(self.graph(), None, "{how:?}");
        }

        fn mixer_focused(&mut self) -> bool {
            self.section.update_in(self.cx, |section, window, _| {
                section.focus.is_focused(window)
            })
        }

        fn escapes(&mut self) -> usize {
            self.page.read_with(self.cx, |page, _| page.escapes)
        }
    }

    #[gpui::test]
    fn the_mixer_has_the_keys_when_a_graph_leaves_with_the_focus(cx: &mut TestAppContext) {
        for place in PLACES {
            for how in [Leaves::Sliders, Leaves::Closed, Leaves::AppGone] {
                if place == "master" && how == Leaves::AppGone {
                    continue;
                }
                let at = format!("{place}, {how:?}");
                let set = points(&[(1000.0, 3.0)]);
                let name = format!("au-eq-leaves-{how:?}");
                let (mut shown, of) = Shown::at_place(&name, place, set, cx);
                shown.pick(0);
                assert!(!shown.mixer_focused(), "{at}: the point has the focus");
                shown.leave(how, of);
                assert!(shown.mixer_focused(), "{at}");
                shown.press("escape");
                assert_eq!(shown.escapes(), 1, "{at}: Escape goes on to the popover");
                if how == Leaves::AppGone {
                    continue;
                }
                if place == "strip" {
                    shown.select(Some(MUSIC));
                }
                let louder = if place == "strip" { "up" } else { "right" };
                shown.wait(FOCUS_GUARD);
                shown.press(louder);
                assert!(music(&shown.setup).volume > 40, "{at}: {louder}");
                shown.press("r");
                assert_eq!(music(&shown.setup).volume, 100, "{at}: r");
                shown.press("m");
                assert!(music(&shown.setup).muted, "{at}: m");
            }
        }
    }

    const MS: Duration = Duration::from_millis(1);

    impl Shown<'_> {
        /// `key` goes down, or repeats: on macOS and X11 a repeat does not say that it is one.
        fn key_down(&mut self, key: &'static str) {
            self.cx.simulate_keystrokes(key);
            self.draw();
        }

        fn wait(&mut self, time: Duration) {
            self.cx.background_executor.advance_clock(time);
        }

        /// The browser's graph with the focus on its point; Music, at 40 %, is the selected row.
        fn beside_music<'a>(name: &str, cx: &'a mut TestAppContext) -> Shown<'a> {
            let (mut shown, _) = Shown::at_place(name, "app", points(&[(1000.0, 3.0)]), cx);
            shown.arrange();
            shown.set_strip_points(BROWSER, points(&[(1000.0, 3.0), (4000.0, 2.0)]));
            shown.open(Some(row_of(BROWSER)));
            shown.pick(0);
            assert!(!shown.mixer_focused());
            shown
        }

        /// The browser quits; the mixer has the focus and Music is still selected.
        fn browser_quits(&mut self) {
            let left = scene()
                .into_iter()
                .filter(|process| ![101, 102].contains(&process.pid.0));
            self.setup.source.emit(left.collect(), Some("speakers"));
            let handle = self.setup.handle.clone();
            wait_until("gone", || {
                let apps = handle.apps();
                apps.iter().all(|app| app.key().as_deref() != Some(BROWSER))
            });
            self.sync();
            assert_eq!(self.graph(), None);
            assert!(self.mixer_focused());
            assert_eq!(self.arranged().0.as_deref(), Some(MUSIC));
        }
    }

    #[gpui::test]
    fn a_key_for_a_graph_that_left_changes_no_sound_and_no_order(cx: &mut TestAppContext) {
        const KEYS: [&str; 9] = [
            "backspace",
            "r",
            "m",
            "left",
            "right",
            "shift-left",
            "shift-right",
            "alt-shift-up",
            "alt-shift-down",
        ];
        let mut shown = Shown::beside_music("au-eq-late-press", cx);
        wait_until("saved", || shown.saved()["volume"] == 40);
        shown.browser_quits();
        let (heard, arranged) = (sound(&shown.setup), shown.arranged());
        for key in KEYS {
            shown.press(key);
            assert_eq!(sound(&shown.setup), heard, "{key}");
            assert_eq!(shown.arranged(), arranged, "{key}");
        }
        drained(&shown.setup);
        assert_eq!(shown.saved()["volume"], 40);
        shown.press("up");
        assert_ne!(shown.arranged().0, arranged.0, "the selection moves");
    }

    #[gpui::test]
    fn a_key_held_for_a_graph_that_left_stays_blocked_until_its_release(cx: &mut TestAppContext) {
        let mut shown = Shown::beside_music("au-eq-late-held", cx);
        shown.key_down("right");
        shown.browser_quits();
        for wait in [5000, 30, 30, 1000, 30] {
            shown.wait(wait * MS);
            shown.key_down("right");
            assert_eq!(music(&shown.setup).volume, 40, "after {wait} ms");
        }
        shown.press("left");
        assert_eq!(music(&shown.setup).volume, 35, "another key is a new one");
        shown.press("right");
        assert_eq!(music(&shown.setup).volume, 35, "its last repeat");
        shown.press("right");
        assert_eq!(music(&shown.setup).volume, 40, "after its release");
    }

    #[gpui::test]
    fn the_mixers_keys_work_again_when_the_guard_has_passed(cx: &mut TestAppContext) {
        let mut shown = Shown::beside_music("au-eq-guard-time", cx);
        shown.browser_quits();
        shown.wait(FOCUS_GUARD - MS);
        shown.key_down("left");
        assert_eq!(music(&shown.setup).volume, 40, "just before");
        shown.wait(MS);
        shown.key_down("left");
        assert_eq!(music(&shown.setup).volume, 40, "its repeat just after");
        shown.press("right");
        assert_eq!(music(&shown.setup).volume, 45, "a fresh key just after");
        shown.press("left");
        shown.press("left");
        assert_eq!(music(&shown.setup).volume, 40, "released and pressed");
    }

    #[gpui::test]
    fn a_late_key_whose_release_was_missed_works_after_the_repeat_gap(cx: &mut TestAppContext) {
        let gap = crate::ui::graph_view::REPEAT_GAP;
        let mut shown = Shown::beside_music("au-eq-late-missed", cx);
        shown.key_down("right");
        shown.browser_quits();
        shown.wait(gap - MS);
        shown.key_down("right");
        assert_eq!(music(&shown.setup).volume, 40, "just below the gap");
        shown.wait(gap);
        shown.key_down("right");
        assert_eq!(music(&shown.setup).volume, 45, "at the gap");
    }

    #[gpui::test]
    fn a_key_held_while_sliders_is_clicked_leaves_the_strips_volume(cx: &mut TestAppContext) {
        let set = points(&[(1000.0, 3.0)]);
        let (mut shown, of) = Shown::at_place("au-eq-late-strip", "strip", set, cx);
        shown.pick(0);
        shown.key_down("up");
        assert_ne!(shown.choice(of).1, set, "the point's key");
        shown.leave(Leaves::Sliders, of);
        assert!(shown.mixer_focused());
        assert_eq!(shown.selected().as_deref(), Some(MUSIC));
        for wait in [30, 30, 2000, 30] {
            shown.wait(wait * MS);
            shown.key_down("up");
            assert_eq!(music(&shown.setup).volume, 40, "after {wait} ms");
        }
        shown.press("up");
        shown.press("up");
        assert_eq!(music(&shown.setup).volume, 45, "after its release");
    }

    #[gpui::test]
    fn a_click_in_the_mixer_ends_the_guard(cx: &mut TestAppContext) {
        let mut shown = Shown::beside_music("au-eq-guard-click", cx);
        shown.key_down("right");
        shown.browser_quits();
        shown.key_down("right");
        assert_eq!(music(&shown.setup).volume, 40);
        shown.down((WIDE / 2.0, 990.0));
        shown.up((WIDE / 2.0, 990.0));
        assert!(shown.mixer_focused());
        shown.key_down("right");
        assert_eq!(music(&shown.setup).volume, 45, "the held key");
        shown.press("backspace");
        assert_eq!(music(&shown.setup).volume, 100, "a new key");
    }

    #[gpui::test]
    fn the_focus_the_user_gave_the_mixer_has_no_guard(cx: &mut TestAppContext) {
        let mut shown = Shown::beside_music("au-eq-no-guard", cx);
        shown.section.update_in(shown.cx, |section, window, cx| {
            window.focus(&section.focus, cx)
        });
        shown.draw();
        for volume in [45, 50, 55] {
            shown.key_down("right");
            assert_eq!(music(&shown.setup).volume, volume, "held");
        }
        shown.press("backspace");
        assert_eq!(music(&shown.setup).volume, 100, "at once");
    }

    #[gpui::test]
    fn a_graph_that_leaves_takes_no_focus_from_beside_the_mixer(cx: &mut TestAppContext) {
        for place in PLACES {
            for how in [Leaves::Sliders, Leaves::Closed] {
                let at = format!("{place}, {how:?}");
                let set = points(&[(1000.0, 3.0)]);
                let name = format!("au-eq-beside-{how:?}");
                let (mut shown, of) = Shown::at_place(&name, place, set, cx);
                let beside = shown
                    .page
                    .read_with(shown.cx, |page, _| page.beside.clone());
                shown.cx.update(|window, cx| beside.focus(window, cx));
                shown.draw();
                shown.leave(how, of);
                assert!(
                    shown.cx.update(|window, _| beside.is_focused(window)),
                    "{at}"
                );
            }
        }
    }

    #[gpui::test]
    fn a_control_that_leaves_beside_the_mixer_gives_it_no_focus(cx: &mut TestAppContext) {
        let mut shown = Shown::new("au-eq-beside-goes", WIDE, cx);
        let beside = shown
            .page
            .read_with(shown.cx, |page, _| page.beside.clone());
        shown.cx.update(|window, cx| beside.focus(window, cx));
        shown.draw();
        shown.page.update(shown.cx, |page, cx| {
            page.beside = cx.focus_handle();
            cx.notify();
        });
        shown.draw();
        assert!(!shown.mixer_focused());
    }

    impl Shown<'_> {
        /// The selected row, the selected strip and the mixer's order.
        fn arranged(&mut self) -> (Option<String>, Option<String>, Vec<String>) {
            let strip = self.selected();
            self.section.read_with(self.cx, |section, _| {
                (section.selected.clone(), strip, section.order.clone())
            })
        }

        /// Selects Music with one app before it and the browser after it.
        fn arrange(&mut self) {
            let (_, _, mut order) = self.arranged();
            order.retain(|key| key != MUSIC && key != BROWSER);
            assert!(!order.is_empty(), "an app on each side");
            order.splice(1..1, [MUSIC.into(), BROWSER.into()]);
            self.model
                .update(self.cx, |model, cx| model.reorder(&order, cx));
            self.select(Some(MUSIC));
            self.section.update(self.cx, |section, cx| {
                section.selected = Some(MUSIC.into());
                cx.notify();
            });
            self.draw();
            assert_eq!(self.arranged().2, order);
        }

        fn focused(&mut self) -> Option<gpui::FocusHandle> {
            self.cx.update(|window, cx| window.focused(cx))
        }
    }

    #[gpui::test]
    fn no_key_selects_or_moves_an_app_inside_an_equalizer(cx: &mut TestAppContext) {
        const MOVES: [&str; 2] = ["alt-shift-up", "alt-shift-down"];
        const IN_ROWS: [&str; 2] = ["up", "down"];
        const IN_STRIPS: [&str; 4] = ["left", "right", "alt-shift-left", "alt-shift-right"];
        for place in PLACES {
            let before = points(&[(1000.0, 3.0)]);
            let (mut shown, of) = Shown::at_place("au-eq-select-keys", place, before, cx);
            shown.arrange();
            if place == "strip" {
                assert_eq!(shown.selected().as_deref(), Some(MUSIC));
            }
            let strips = place == "strip";
            let own: &[&str] = if strips { &IN_STRIPS } else { &IN_ROWS };
            let keys = || MOVES.iter().chain(own).copied();
            let arranged = shown.arranged();

            for (stop, steps) in [("chip", -4), ("point", 0), ("add", 1), ("kind", 3)] {
                for key in keys() {
                    let at = format!("{place}, {key} on {stop}");
                    shown.put_back(of, before);
                    shown.pick(0);
                    for _ in 0..i32::abs(steps) {
                        shown.cx.update(|window, cx| match steps {
                            ..0 => window.focus_prev(cx),
                            _ => window.focus_next(cx),
                        });
                        shown.draw();
                    }
                    let focus = shown.focused();
                    shown.press(key);
                    assert_eq!(shown.arranged(), arranged, "{at}");
                    assert_eq!(shown.focused(), focus, "{at}: the focus");
                    let moved = shown.choice(of).1 != before;
                    let points_own = stop == "point" && own[..2].contains(&key);
                    assert_eq!(moved, points_own, "{at}: only a point's own arrow");
                }
                let set = shown.choice(of);
                match stop {
                    "chip" => shown.press("space"),
                    "point" => shown.press("delete"),
                    "add" => shown.press("space"),
                    _ => {
                        shown.tab();
                        shown.press("space");
                    }
                }
                assert_ne!(shown.choice(of), set, "{place}: the focus was on {stop}");
            }

            for key in keys() {
                shown.arrange();
                shown.section.update_in(shown.cx, |section, window, cx| {
                    window.focus(&section.focus, cx)
                });
                shown.draw();
                shown.press(key);
                let (row, strip, order) = shown.arranged();
                let at = format!("{place}, {key}: the mixer's key");
                if key.starts_with("alt") {
                    assert_ne!(order, arranged.2, "{at}");
                } else {
                    assert_eq!(order, arranged.2, "{at}");
                    let selected = if strips { strip } else { row };
                    assert_ne!(selected.as_deref(), Some(MUSIC), "{at}");
                }
            }
        }
    }

    #[gpui::test]
    fn enter_reaches_the_controls_of_each_point_and_escape_goes_back(cx: &mut TestAppContext) {
        for place in PLACES {
            let mut set = points(&[(4000.0, 1.0), (100.0, 3.0), (800.0, -2.0)]);
            let (mut shown, of) = Shown::at_place("au-eq-enter", place, set, cx);
            for slot in [1, 2, 0] {
                let at = format!("{place}, slot {slot}");
                shown.pick(slot);
                shown.press("enter");
                assert_eq!(
                    shown.choice(of).1,
                    set,
                    "{at}: Enter itself changes nothing"
                );
                shown.tab();
                shown.press("space");
                let shelf = with_kind(set, slot, BandKind::LowShelf);
                assert_eq!(shown.choice(of).1, shelf, "{at}: the second kind");
                shown.press("escape");
                shown.press("up");
                let moved = shown.choice(of).1;
                for other in 0..3 {
                    let (now, before) = (moved.0[other], shelf.0[other]);
                    assert_eq!(now != before, other == slot, "{at}: {other}");
                }
                shown.press("enter");
                for _ in 0..3 {
                    shown.tab();
                }
                shown.press("right");
                let wide = shown.choice(of).1;
                for other in 0..3 {
                    let (now, before) = (wide.0[other], moved.0[other]);
                    assert_eq!(now != before, other == slot, "{at}, width: {other}");
                }
                assert_eq!(music(&shown.setup).volume, 40, "{at}");
                set = wide;
            }
        }
    }

    mod saved_presets {
        use super::*;
        use crate::service::{MAX_NAME_CHARS, MAX_PRESETS, Preset, PresetSource, SavedCurve};

        const NIGHT: SavedCurve = SavedCurve::Bands([-3, 4, 0, 0, 0, 12, -12, 0, 1, 2]);
        const LONG: &str = "Evening headphones quiet";
        const NOTE: &str = "eq-save-note";

        fn desk() -> SavedCurve {
            SavedCurve::Points(points(&[(100.0, 3.0), (2500.0, -4.5)]))
        }

        fn choice(preset: &Preset) -> Option<EqChoice> {
            Some(preset.saved().into())
        }

        impl Shown<'_> {
            fn preset(&mut self, name: &str, curve: SavedCurve) -> Preset {
                let source = PresetSource::Curve(curve);
                let preset = self.setup.handle.save_preset(name, source, &[]).unwrap();
                self.sync();
                preset
            }

            /// The equalizer at `place`, with "Night" (sliders, `saved-1`) and "Desk" (points,
            /// `saved-2`) saved.
            fn with_two<'a>(
                name: &str,
                place: &str,
                cx: &'a mut TestAppContext,
            ) -> (Shown<'a>, &'static str, Preset, Preset) {
                let (mut shown, of) = Shown::at_place(name, place, points(&[]), cx);
                let (night, desk) = (shown.preset("Night", NIGHT), shown.preset("Desk", desk()));
                assert_eq!((night.id, desk.id), (1, 2));
                (shown, of, night, desk)
            }

            fn set_curve(&mut self, of: &str, curve: &[i64; BANDS]) {
                let handle = &self.setup.handle;
                if of == logic::SPEAKERS_STRIP {
                    handle.set_master_equalizer_bands(curve).unwrap();
                } else {
                    handle.set_equalizer_bands(of, curve).unwrap();
                }
                self.sync();
            }

            fn typed(&mut self) -> String {
                self.section
                    .read_with(self.cx, |section, cx| section.eq_presets.typed(cx))
            }

            fn type_name(&mut self, name: &str) {
                self.cx.simulate_input(name);
                self.draw();
            }

            fn note(&mut self) -> Option<String> {
                let note = self
                    .section
                    .read_with(self.cx, |section, _| section.eq_presets.note_text());
                assert_eq!(self.drawn(NOTE), note.is_some());
                note
            }

            /// Stops per-app audio, so the service refuses every change of the presets.
            fn stop_audio(&mut self) {
                assert!(self.setup.registry.sync(&|_| false).is_empty());
            }

            fn names(&mut self) -> Vec<String> {
                let presets = self.setup.handle.presets();
                let names = presets.list().iter().map(|preset| preset.name.clone());
                names.collect()
            }

            /// The ids of the lit chips of the equalizer of strip `of`.
            fn lit(&mut self, of: &str) -> Vec<String> {
                let target = EqTarget::of_strip(of);
                self.model.read_with(self.cx, |model, _| {
                    let shown = model.equalizer_shown(&target).unwrap();
                    let mode = model.eq_mode(&target).unwrap();
                    let chips = shown.chips(mode, &model.presets).into_iter();
                    chips
                        .filter(|(_, on)| *on)
                        .map(|(chip, _)| chip.id())
                        .collect()
                })
            }
        }

        const CURVE: [i64; BANDS] = [5, 0, 0, -1, 0, 0, 0, 0, 0, -3];
        /// Far from the middle of every slider, where a popover's buttons are.
        const HIGH: [i64; BANDS] = [9; BANDS];
        /// Of a button's width: the gaps between the sliders are wide, but not under all of these.
        const PARTS: [f32; 3] = [0.1, 0.5, 0.9];

        #[gpui::test]
        fn a_sliders_user_comes_back_from_a_preset_of_points_with_custom(cx: &mut TestAppContext) {
            for place in PLACES {
                let (mut shown, of, night, desk) = Shown::with_two("au-eq-sv-sl", place, cx);
                shown.set_curve(of, &CURVE);
                assert_eq!(shown.graph(), None, "{place}");
                for ways in [
                    &["eq-chip-saved-2"][..],
                    &["eq-chip-saved-2", "eq-chip-saved-1"],
                ] {
                    for way in ways {
                        shown.click(way);
                    }
                    let wanted = if ways.len() == 1 { &desk } else { &night };
                    assert_eq!(shown.choice(of).0, choice(wanted), "{place}");
                    assert_eq!(shown.lit(of), [format!("saved-{}", wanted.id)], "{place}");
                    let graph = (ways.len() == 1).then(|| desk.curve.curve());
                    assert_eq!(shown.graph(), graph, "{place}: only points force the graph");
                    shown.click("eq-chip-custom");
                    assert_eq!(shown.choice(of).0, Some(EqChoice::Custom), "{place}");
                    assert_eq!(shown.graph(), None, "{place}");
                    assert_eq!(shown.sliders().map(|db| db as i64), CURVE, "{place}");
                    assert_eq!(shown.lit(of), ["custom"], "{place}");
                }
            }
        }

        #[gpui::test]
        fn a_points_user_comes_back_from_a_preset_of_sliders_with_custom(cx: &mut TestAppContext) {
            let set = points(&[(1000.0, 3.0), (100.0, -6.0)]);
            for place in PLACES {
                let (mut shown, of, night, _) = Shown::with_two("au-eq-sv-pt", place, cx);
                shown.set_strip_points(of, set);
                shown.click("eq-chip-saved-1");
                assert_eq!(shown.choice(of), (choice(&night), set), "{place}: kept");
                let gains = shown.graph().expect("the graph stays").bands;
                assert_eq!(gains[1].map(|band| band.db), Some(4.0), "{place}");
                shown.click("eq-chip-custom");
                assert_eq!(shown.choice(of), (Some(EqChoice::Points), set), "{place}");
                assert_eq!(shown.graph(), Some(set.curve()), "{place}");
            }
        }

        #[gpui::test]
        fn the_switch_goes_back_to_the_preset_the_sliders_showed_while_it_exists(
            cx: &mut TestAppContext,
        ) {
            for place in PLACES {
                let (mut shown, of, night, desk) = Shown::with_two("au-eq-sv-sw", place, cx);
                shown.set_curve(of, &CURVE);
                shown.click("eq-chip-saved-1");
                shown.click("eq-chip-saved-2");
                shown.click(TO_SLIDERS);
                assert_eq!(shown.choice(of).0, choice(&night), "{place}");
                assert_eq!(shown.graph(), None, "{place}");

                shown.click("eq-chip-saved-2");
                assert_eq!(shown.choice(of).0, choice(&desk), "{place}");
                shown.setup.handle.delete_preset(night.id).unwrap();
                shown.sync();
                assert!(!shown.drawn("eq-chip-saved-1"), "{place}");
                shown.click(TO_SLIDERS);
                assert_eq!(shown.choice(of).0, Some(EqChoice::Custom), "{place}");
                assert_eq!(shown.sliders().map(|db| db as i64), CURVE, "{place}");
            }
        }

        #[gpui::test]
        fn an_edit_of_a_preset_lights_custom_and_leaves_the_preset(cx: &mut TestAppContext) {
            for place in PLACES {
                let (mut shown, of, ..) = Shown::with_two("au-eq-sv-ed", place, cx);
                let before = shown.setup.handle.presets();
                shown.set_curve(of, &CURVE);
                shown.click("eq-chip-saved-1");
                assert_eq!(shown.lit(of), ["saved-1"], "{place}");
                let target = EqTarget::of_strip(of);
                shown.section.update(shown.cx, |section, cx| {
                    section.change_equalizer(&target, EqChange::Band(2, 6), cx)
                });
                shown.draw();
                assert_eq!(shown.lit(of), ["custom"], "{place}: a slider");
                let moved = [-3.0, 4.0, 6.0, 0.0, 0.0, 12.0, -12.0, 0.0, 1.0, 2.0];
                assert_eq!(shown.sliders(), moved, "{place}");

                shown.click("eq-chip-saved-2");
                assert_eq!(shown.lit(of), ["saved-2"], "{place}");
                let (x, y) = shown.handle(0);
                shown.down((x, y));
                shown.drag((x, y - 20.0));
                shown.up((x, y - 20.0));
                assert_eq!(shown.lit(of), ["custom"], "{place}: a point");
                let (own, set) = shown.choice(of);
                assert_eq!(own, Some(EqChoice::Points), "{place}");
                let was = desk().points();
                assert_ne!(set.0[0], was.0[0], "{place}: moved");
                assert_eq!(set.0[1], was.0[1], "{place}: the other stays");
                assert_eq!(shown.setup.handle.presets(), before, "{place}");
            }
        }

        #[gpui::test]
        fn a_follower_shows_and_names_the_masters_preset(cx: &mut TestAppContext) {
            let (mut shown, _, night, desk) = Shown::with_two("au-eq-sv-fo", "strip", cx);
            let handle = shown.setup.handle.clone();
            handle.follow_master_equalizer(MUSIC).unwrap();
            for (preset, name) in [(&night, "Night"), (&desk, "Desk")] {
                handle.set_master_equalizer(preset.saved().into()).unwrap();
                shown.sync();
                let app = music(&shown.setup);
                assert_eq!(
                    (app.equalizer_own, Some(app.equalizer)),
                    (None, choice(preset))
                );
                let tooltip = shown.model.read_with(shown.cx, |model, _| {
                    logic::row_equalizer_tooltip(&app, &model.presets)
                });
                assert_eq!(tooltip, format!("Equalizer: {name}"));
                assert_eq!(shown.lit(MUSIC), ["default"]);
                assert!(shown.drawn("eq-processing-line"), "{name}");
            }
            assert_eq!(
                shown.graph(),
                Some(desk.curve.curve()),
                "points show the graph"
            );
        }

        #[gpui::test]
        fn tab_reaches_every_chip_in_order_and_enter_and_space_press_it(cx: &mut TestAppContext) {
            let set = points(&[(1000.0, 3.0)]);
            let (mut shown, of, night, desk) = Shown::with_two("au-eq-sv-tab", "app", cx);
            shown.set_strip_points(of, set);
            shown.pick(0);
            for _ in 0..app_eq_cells(2) {
                shown.cx.update(|window, cx| window.focus_prev(cx));
            }
            let wanted = std::iter::once(None)
                .chain(EqPreset::ALL.map(|preset| Some(preset.into())))
                .chain([Some(EqChoice::Points), choice(&night), choice(&desk)]);
            for (at, wanted) in wanted.enumerate() {
                if at > 0 {
                    shown.tab();
                }
                shown.press(if at % 2 == 0 { "enter" } else { "space" });
                assert_eq!(shown.choice(of).0, wanted, "stop {at}");
            }
            shown.cx.update(|window, cx| window.focus_prev(cx));
            shown.press("enter");
            assert_eq!(shown.choice(of).0, choice(&night), "Enter too");
        }

        #[gpui::test]
        fn the_chip_of_a_long_name_is_as_wide_as_the_others(cx: &mut TestAppContext) {
            for (name, width) in [("au-eq-sv-w", WIDE), ("au-eq-sv-n", NARROW)] {
                let mut shown = Shown::new(name, width, cx);
                shown.preset(LONG, NIGHT);
                let long = shown.cx.debug_bounds("eq-chip-saved-1").expect("the chip");
                let rock = shown.cx.debug_bounds("eq-chip-rock").expect("a neighbour");
                let wider = f32::from(long.size.width - rock.size.width);
                assert!(wider.abs() <= 0.5, "{width}: {wider}");
                assert_eq!(long.size.height, rock.size.height, "{width}");
                let row = shown.cx.debug_bounds("equalizer-row").expect("the row");
                assert!(long.right() <= row.right(), "{width}");
            }
        }

        #[gpui::test]
        fn the_row_with_presets_is_as_high_as_the_mixer_counts(cx: &mut TestAppContext) {
            for place in PLACES {
                let (mut shown, of) =
                    Shown::at_place("au-eq-sv-high", place, points(&[(500.0, 3.0)]), cx);
                let mut saved = 0;
                for count in [0, 1, MAX_PRESETS] {
                    while saved < count {
                        saved += 1;
                        shown.preset(&format!("Preset {saved}"), NIGHT);
                    }
                    let cells = if of == logic::SPEAKERS_STRIP {
                        master_eq_cells(count)
                    } else {
                        app_eq_cells(count)
                    };
                    for (id, mode) in [(TO_POINTS, EqMode::Points), (TO_SLIDERS, EqMode::Sliders)] {
                        shown.click(id);
                        let at = format!("{place}, {count}, {mode:?}");
                        let own = logic::switched_equalizer_row_height(mode, cells, WIDE);
                        assert_eq!(shown.row_height(), own + shown.line_space(), "{at}");
                        let row = shown.cx.debug_bounds("equalizer-row").expect("the row");
                        let edit = shown.drawn("eq-edit-presets");
                        assert_eq!(edit, count > 0, "{at}: nothing to edit without one");
                        for chip in ["eq-chip-custom", RESET] {
                            let chip = shown.cx.debug_bounds(chip).expect("a cell");
                            assert!(chip.bottom() < row.bottom(), "{at}");
                        }
                    }
                }
            }
        }

        mod save {
            use super::*;
            use crate::ui::eq_presets::tests::at_save_button;

            const CELL: &str = "eq-save-preset";
            const FORM: &str = "eq-save-form";
            const CONFIRM: &str = "eq-save-confirm";
            const CANCEL: &str = "eq-save-cancel";

            impl Shown<'_> {
                fn at_save_button(&mut self) -> bool {
                    let section = self.section.clone();
                    self.cx
                        .update(|window, cx| at_save_button(section.read(cx), window))
                }

                /// `CURVE` as the own curve at `place`, with no preset saved.
                fn with_curve<'a>(
                    name: &str,
                    place: &str,
                    cx: &'a mut TestAppContext,
                ) -> (Shown<'a>, &'static str) {
                    let (mut shown, of) = Shown::at_place(name, place, points(&[]), cx);
                    shown.set_curve(of, &CURVE);
                    (shown, of)
                }
            }

            fn curve() -> SavedCurve {
                SavedCurve::Bands(CURVE.map(|db| db as i8))
            }

            #[gpui::test]
            fn a_row_of_clicks_on_save_preset_opens_or_closes_its_form_once(
                cx: &mut TestAppContext,
            ) {
                let (mut shown, _) = Shown::with_curve("au-eq-save-row", PLACES[0], cx);
                let at = shown.cx.debug_bounds(CELL).expect(CELL).center();
                for (row, clicks, open) in [
                    ("begun elsewhere", &[2, 3][..], false),
                    ("the first", &[1, 2, 3], true),
                    ("the next", &[1, 2, 3], false),
                ] {
                    for click_count in clicks {
                        crate::ui::click_tests::click_at(at, *click_count, shown.cx);
                        shown.draw();
                        assert_eq!(shown.drawn(FORM), open, "{row}, click {click_count}");
                    }
                }
            }

            #[gpui::test]
            fn enter_saves_a_new_name_and_the_target_plays_it(cx: &mut TestAppContext) {
                for place in PLACES {
                    let (mut shown, of) = Shown::with_curve("au-eq-save-new", place, cx);
                    assert!(!shown.drawn(FORM), "{place}");
                    shown.click(CELL);
                    assert!(shown.drawn(FORM), "{place}");
                    assert_eq!(shown.typed(), "", "{place}: no preset to start from");
                    shown.type_name("Night");
                    assert_eq!(shown.typed(), "Night", "{place}: the field has the focus");
                    assert_eq!(shown.names(), [""; 0], "{place}: not before Enter");
                    shown.press("enter");
                    let presets = shown.setup.handle.presets();
                    let night = presets.by_name("Night").expect("saved").clone();
                    assert_eq!(night.curve, curve(), "{place}");
                    assert_eq!(shown.choice(of).0, choice(&night), "{place}");
                    assert_eq!(shown.lit(of), ["saved-1"], "{place}");
                    assert!(!shown.drawn(FORM), "{place}: closed");
                    assert!(shown.at_save_button(), "{place}");
                }
            }

            #[gpui::test]
            fn the_buttons_save_or_give_up_and_go_back_to_the_cell(cx: &mut TestAppContext) {
                let (mut shown, of) = Shown::with_curve("au-eq-save-btn", "app", cx);
                shown.click(CELL);
                shown.type_name("Night");
                shown.click(CANCEL);
                assert_eq!(shown.names(), [""; 0]);
                assert!(!shown.drawn(FORM) && shown.at_save_button());
                assert_eq!(shown.lit(of), ["custom"]);

                shown.press("space");
                assert!(shown.drawn(FORM), "Space presses the cell");
                assert_eq!(shown.typed(), "", "what was given up is gone");
                shown.type_name("Day");
                shown.click(CONFIRM);
                assert_eq!(shown.names(), ["Day"]);
                assert!(!shown.drawn(FORM) && shown.at_save_button());
                shown.press("enter");
                assert!(shown.drawn(FORM), "Enter presses the cell too");
                assert_eq!(shown.typed(), "Day", "the preset that plays");
            }

            #[gpui::test]
            fn no_key_of_the_mixer_works_in_the_name_field(cx: &mut TestAppContext) {
                for place in PLACES {
                    let (mut shown, of) = Shown::with_curve("au-eq-save-keys", place, cx);
                    let state = |shown: &mut Shown| {
                        let app = music(&shown.setup);
                        (app.volume, app.muted, shown.choice(of), shown.arranged())
                    };
                    let before = state(&mut shown);
                    shown.click(CELL);
                    shown.type_name("mr");
                    assert_eq!(shown.typed(), "mr", "{place}");
                    for key in [
                        "left",
                        "right",
                        "up",
                        "down",
                        "shift-left",
                        "shift-right",
                        "shift-up",
                        "shift-down",
                        "alt-shift-up",
                        "alt-shift-down",
                        "end",
                        "backspace",
                        "space",
                    ] {
                        shown.press(key);
                        assert_eq!(state(&mut shown), before, "{place}: {key}");
                        assert!(shown.drawn(FORM), "{place}: {key}");
                    }
                    assert_ne!(shown.typed(), "mr", "{place}: the field had the keys");
                    for button in ["cancel", "save"] {
                        shown.tab();
                        for key in ["m", "r", "backspace", "left", "up"] {
                            shown.press(key);
                            assert_eq!(state(&mut shown), before, "{place}: {key} on {button}");
                        }
                    }
                }
            }

            #[gpui::test]
            fn escape_closes_only_the_popover(cx: &mut TestAppContext) {
                for place in PLACES {
                    let (mut shown, _) = Shown::with_curve("au-eq-save-esc", place, cx);
                    for tabs in 0..3 {
                        shown.click(CELL);
                        shown.type_name("Night");
                        for _ in 0..tabs {
                            shown.tab();
                        }
                        shown.press("escape");
                        assert!(!shown.drawn(FORM), "{place}, {tabs}");
                        assert!(shown.at_save_button(), "{place}, {tabs}");
                        assert_eq!(shown.escapes(), 0, "{place}, {tabs}");
                    }
                    assert_eq!(shown.names(), [""; 0], "{place}");
                    shown.press("escape");
                    assert_eq!(shown.escapes(), 1, "{place}: the next one goes on");
                }
            }

            #[gpui::test]
            fn a_flat_curve_cannot_be_saved(cx: &mut TestAppContext) {
                for place in PLACES {
                    let (mut shown, of) =
                        Shown::at_place("au-eq-save-flat", place, points(&[]), cx);
                    let mut one = [0; BANDS];
                    for (db, opens) in [(0, false), (1, true), (0, false), (-1, true)] {
                        one[9] = db;
                        shown.set_curve(of, &one);
                        shown.click(CELL);
                        assert_eq!(shown.drawn(FORM), opens, "{place}: {db}");
                        if opens {
                            shown.press("escape");
                        }
                    }
                    shown.set_strip_points(of, points(&[(500.0, 0.0)]));
                    shown.click(CELL);
                    assert!(!shown.drawn(FORM), "{place}: a point at 0 dB");
                    shown.set_strip_points(of, points(&[(500.0, 0.5)]));
                    shown.click(CELL);
                    assert!(shown.drawn(FORM), "{place}: a point off 0 dB");
                }
            }

            #[gpui::test]
            fn tab_goes_from_the_name_to_cancel_and_save_and_round(cx: &mut TestAppContext) {
                let (mut shown, _) = Shown::with_curve("au-eq-save-tab", "app", cx);
                shown.click(CELL);
                shown.tab();
                shown.press("space");
                assert!(!shown.drawn(FORM), "Cancel is the second stop");
                shown.click(CELL);
                shown.type_name("Night");
                shown.tab();
                shown.tab();
                shown.press("space");
                assert_eq!(shown.names(), ["Night"], "Save is the third");
            }

            #[gpui::test]
            fn the_field_starts_with_the_preset_the_curve_comes_from(cx: &mut TestAppContext) {
                for place in PLACES {
                    let (mut shown, of, night, _) = Shown::with_two("au-eq-save-from", place, cx);
                    let starts_with = |shown: &mut Shown, name: &str, why: &str| {
                        shown.click(CELL);
                        assert_eq!(shown.typed(), name, "{place}: {why}");
                        shown.press("escape");
                    };
                    shown.set_curve(of, &CURVE);
                    starts_with(&mut shown, "", "an own curve");
                    shown.click("eq-chip-rock");
                    starts_with(&mut shown, "", "a built-in preset");
                    shown.click("eq-chip-saved-1");
                    starts_with(&mut shown, "Night", "it plays");
                    let target = EqTarget::of_strip(of);
                    for band in [2, 3] {
                        shown.section.update(shown.cx, |section, cx| {
                            section.change_equalizer(&target, EqChange::Band(band, 6), cx)
                        });
                        shown.draw();
                        starts_with(&mut shown, "Night", "an edit of it");
                    }
                    shown.click("eq-chip-rock");
                    starts_with(&mut shown, "", "a built-in preset again");
                    shown.click("eq-chip-custom");
                    starts_with(&mut shown, "Night", "back to the edit");

                    shown.click(CELL);
                    shown.type_name("Day");
                    assert_eq!(shown.typed(), "Day", "{place}");
                    shown.press("escape");
                    shown
                        .setup
                        .handle
                        .rename_preset(night.id, "Dusk", &[])
                        .unwrap();
                    shown.sync();
                    starts_with(&mut shown, "Dusk", "renamed");
                    shown.setup.handle.delete_preset(night.id).unwrap();
                    shown.sync();
                    starts_with(&mut shown, "", "deleted");
                }
            }

            #[gpui::test]
            fn the_sliders_stay_after_a_save_though_the_graph_was_asked_for(
                cx: &mut TestAppContext,
            ) {
                for place in PLACES {
                    let (mut shown, of) = Shown::with_curve("au-eq-save-view", place, cx);
                    let target = EqTarget::of_strip(of);
                    shown.model.update(shown.cx, |model, _| {
                        model.eq_views.entry(target).or_default().asked = EqMode::Points;
                    });
                    shown.draw();
                    assert_eq!(shown.graph(), None, "{place}");
                    shown.click(CELL);
                    shown.type_name("Night");
                    shown.press("enter");
                    assert_eq!(shown.lit(of), ["saved-1"], "{place}");
                    assert_eq!(shown.graph(), None, "{place}");
                    shown.click("eq-chip-custom");
                    assert_eq!(shown.choice(of).0, Some(EqChoice::Custom), "{place}");
                }
            }

            const QUESTION: &str = "“Night” already exists. Replace it? It changes in every app \
                that uses it.";

            #[gpui::test]
            fn an_existing_name_is_replaced_only_by_a_second_press(cx: &mut TestAppContext) {
                for place in PLACES {
                    let (mut shown, of, night, desk) =
                        Shown::with_two("au-eq-save-again", place, cx);
                    shown.set_curve(of, &CURVE);
                    let before = shown.setup.handle.presets();
                    shown.click(CELL);
                    shown.type_name(" night ");
                    shown.press("enter");
                    assert_eq!(shown.note().as_deref(), Some(QUESTION), "{place}");
                    assert_eq!(shown.setup.handle.presets(), before, "{place}");
                    assert_eq!(shown.lit(of), ["custom"], "{place}");

                    shown.cx.update(|window, cx| {
                        window.focus_prev(cx);
                        window.focus_prev(cx);
                    });
                    shown.press("enter");
                    assert_eq!(shown.note().as_deref(), Some(QUESTION), "{place}");
                    assert_eq!(shown.setup.handle.presets(), before, "{place}");

                    shown.press("enter");
                    assert!(!shown.drawn(FORM) && shown.at_save_button(), "{place}");
                    let presets = shown.setup.handle.presets();
                    let now = presets.get(night.id).expect("Night").clone();
                    assert_eq!(
                        (now.name.as_str(), now.curve),
                        ("Night", curve()),
                        "{place}"
                    );
                    assert_eq!(presets.get(desk.id), Some(&desk), "{place}");
                    assert_eq!(presets.list().len(), 2, "{place}");
                    assert_eq!(shown.choice(of).0, choice(&now), "{place}");
                }
            }

            #[gpui::test]
            fn an_edited_preset_is_saved_again_without_typing(cx: &mut TestAppContext) {
                for place in PLACES {
                    let (mut shown, of, night, _) = Shown::with_two("au-eq-save-edit", place, cx);
                    shown.set_curve(of, &CURVE);
                    shown.click("eq-chip-saved-1");
                    let target = EqTarget::of_strip(of);
                    shown.section.update(shown.cx, |section, cx| {
                        section.change_equalizer(&target, EqChange::Band(2, 6), cx)
                    });
                    shown.draw();
                    shown.click(CELL);
                    shown.press("enter");
                    assert_eq!(shown.typed(), "Night", "{place}: Enter takes no text");
                    assert_eq!(shown.note().as_deref(), Some(QUESTION), "{place}");
                    shown.press("enter");
                    let presets = shown.setup.handle.presets();
                    let now = presets.get(night.id).expect("Night").curve;
                    assert_eq!(now.bands()[2], 6, "{place}");
                    assert_eq!(shown.lit(of), ["saved-1"], "{place}");
                }
            }

            #[gpui::test]
            fn typing_after_the_question_saves_again(cx: &mut TestAppContext) {
                let (mut shown, of, night, _) = Shown::with_two("au-eq-save-other", "app", cx);
                shown.set_curve(of, &CURVE);
                shown.click(CELL);
                shown.type_name("Night");
                shown.click(CONFIRM);
                assert_eq!(shown.note().as_deref(), Some(QUESTION));
                shown.click("eq-save-name");
                shown.press("end");
                shown.type_name("2");
                assert_eq!(shown.note(), None);
                shown.click(CONFIRM);
                assert_eq!(shown.names(), ["Night", "Desk", "Night2"]);
                assert_eq!(shown.setup.handle.presets().get(night.id), Some(&night));
                assert_eq!(shown.lit(of), ["saved-3"]);
            }

            #[gpui::test]
            fn a_question_about_a_preset_that_changed_meanwhile_replaces_no_other(
                cx: &mut TestAppContext,
            ) {
                let (mut shown, of, night, _) = Shown::with_two("au-eq-save-race", "app", cx);
                shown.set_curve(of, &CURVE);
                shown.click(CELL);
                shown.type_name("Night");
                shown.press("enter");
                let handle = shown.setup.handle.clone();
                let dusk = handle.rename_preset(night.id, "Dusk", &[]).unwrap();
                shown.press("enter");
                assert_eq!(
                    shown.names(),
                    ["Dusk", "Desk", "Night"],
                    "saved as a new one"
                );
                assert_eq!(handle.presets().get(night.id), Some(&dusk));
            }

            #[gpui::test]
            fn one_press_does_not_both_ask_and_replace(cx: &mut TestAppContext) {
                let (mut shown, of, ..) = Shown::with_two("au-eq-save-held", "app", cx);
                shown.set_curve(of, &CURVE);
                let before = shown.setup.handle.presets();
                shown.click(CELL);
                shown.type_name("Night");
                shown.key_down("enter");
                shown.wait(Duration::from_millis(500));
                shown.key_down("enter");
                shown.wait(30 * MS);
                shown.press("enter");
                assert_eq!(shown.note().as_deref(), Some(QUESTION), "Enter held");
                assert_eq!(shown.setup.handle.presets(), before, "Enter held");

                shown.press("escape");
                shown.click(CELL);
                shown.type_name("Night");
                shown.click(CONFIRM);
                let at = shown.cx.debug_bounds(CONFIRM).expect(CONFIRM).center();
                for click_count in [2, 1] {
                    assert_eq!(shown.setup.handle.presets(), before, "{click_count}");
                    shown.cx.simulate_event(gpui::MouseDownEvent {
                        position: at,
                        button: MouseButton::Left,
                        click_count,
                        ..Default::default()
                    });
                    shown.cx.simulate_event(gpui::MouseUpEvent {
                        position: at,
                        button: MouseButton::Left,
                        click_count,
                        ..Default::default()
                    });
                    shown.draw();
                }
                assert_ne!(shown.setup.handle.presets(), before, "a click of its own");
            }

            #[gpui::test]
            fn two_clicks_before_a_redraw_do_not_both_ask_and_replace(cx: &mut TestAppContext) {
                let (mut shown, of, ..) = Shown::with_two("au-eq-save-hang", "app", cx);
                shown.set_curve(of, &CURVE);
                let before = shown.setup.handle.presets();
                for second in [2, 1] {
                    shown.click(CELL);
                    shown.type_name("Night");
                    let position = shown.cx.debug_bounds(CONFIRM).expect(CONFIRM).center();
                    shown.cx.update(|window, cx| {
                        for click_count in [1, second] {
                            let down = gpui::MouseDownEvent {
                                position,
                                button: MouseButton::Left,
                                click_count,
                                ..Default::default()
                            };
                            let up = gpui::MouseUpEvent {
                                position,
                                button: MouseButton::Left,
                                click_count,
                                ..Default::default()
                            };
                            window.dispatch_event(gpui::PlatformInput::MouseDown(down), cx);
                            window.dispatch_event(gpui::PlatformInput::MouseUp(up), cx);
                        }
                    });
                    shown.draw();
                    assert_eq!(shown.setup.handle.presets(), before, "{second}");
                    assert_eq!(shown.note().as_deref(), Some(QUESTION), "{second}");
                    if second == 2 {
                        shown.press("escape");
                    }
                }
                shown.click(CONFIRM);
                assert_ne!(
                    shown.setup.handle.presets(),
                    before,
                    "the question was seen"
                );
            }

            impl Shown<'_> {
                /// The place at `part` of the width of the button `id`.
                pub(super) fn place_on(&mut self, id: &'static str, part: f32) -> (f32, f32) {
                    let button = self.cx.debug_bounds(id).expect(id);
                    let x = button.left() + button.size.width * part;
                    (f32::from(x), f32::from(button.center().y))
                }

                /// Double-clicks the button `id`, which closes its popover, at `part` of its width;
                /// returns the place.
                pub(super) fn double_click_button(
                    &mut self,
                    id: &'static str,
                    part: f32,
                ) -> (f32, f32) {
                    let at = self.place_on(id, part);
                    self.double_click(at);
                    self.sync();
                    assert!(!self.drawn(id), "{id} closes the popover");
                    at
                }

                /// Whether one click at `at` moves a slider.
                pub(super) fn click_moves_a_slider(&mut self, at: (f32, f32)) -> bool {
                    let before = self.sliders();
                    self.down(at);
                    self.up(at);
                    self.sync();
                    self.sliders() != before
                }
            }

            #[gpui::test]
            fn a_double_click_that_closes_the_popover_moves_no_slider(cx: &mut TestAppContext) {
                for place in PLACES {
                    let (mut shown, of) = Shown::with_curve("au-eq-save-dbl", place, cx);
                    for id in [CANCEL, CONFIRM] {
                        let mut over_a_slider = false;
                        for part in PARTS {
                            shown.set_curve(of, &HIGH);
                            shown.click(CELL);
                            shown.type_name("Night");
                            let at = shown.double_click_button(id, part);
                            let sliders = shown.sliders().map(|db| db as i64);
                            assert_eq!(sliders, HIGH, "{place}: {id}, {part}");
                            let presets = shown.setup.handle.presets();
                            let night = presets.by_name("Night");
                            assert_eq!(night.is_some(), id == CONFIRM, "{place}: {id}, {part}");
                            let (lit, played) = match night {
                                Some(night) => (format!("saved-{}", night.id), choice(night)),
                                None => ("custom".into(), Some(EqChoice::Custom)),
                            };
                            assert_eq!(shown.lit(of), [lit], "{place}: {id}, {part}");
                            assert_eq!(shown.choice(of).0, played, "{place}: {id}, {part}");
                            over_a_slider |= shown.click_moves_a_slider(at);
                            if let Some(night) = night {
                                shown.setup.handle.delete_preset(night.id).unwrap();
                                shown.sync();
                            }
                        }
                        assert!(over_a_slider, "{place}: {id}");
                    }
                }
            }

            #[gpui::test]
            fn a_double_click_that_closes_the_popover_adds_no_point(cx: &mut TestAppContext) {
                for place in PLACES {
                    let (mut shown, of) = Shown::at_place("au-eq-save-pts", place, points(&[]), cx);
                    let row = shown.cx.debug_bounds("equalizer-row").expect("the row");
                    let bottom = f32::from(row.bottom()) - shown.line_space();
                    let far = f32::from(row.right()) - logic::ROW_PADDING - 60.0;
                    shown.double_click((far, bottom - GRAPH_BODY_HEIGHT + 30.0));
                    shown.sync();
                    let set = shown.choice(of).1;
                    let count = |set: &EqPoints| set.0.iter().flatten().count();
                    assert_eq!(count(&set), 1, "{place}");
                    for id in [CANCEL, CONFIRM] {
                        shown.click(CELL);
                        shown.type_name("Night");
                        let at = shown.double_click_button(id, 0.5);
                        assert_eq!(shown.graph(), Some(set.curve()), "{place}: {id}");
                        assert_eq!(shown.choice(of).1, set, "{place}: {id}");
                        if id == CONFIRM {
                            assert_eq!(shown.lit(of), ["saved-1"], "{place}");
                            shown.double_click(at);
                            shown.sync();
                            let added = shown.choice(of).1;
                            assert_eq!(count(&added), 2, "{place}: the graph is there");
                        }
                    }
                }
            }

            #[gpui::test]
            fn enter_held_after_a_save_does_not_open_the_popover_again(cx: &mut TestAppContext) {
                let (mut shown, _) = Shown::with_curve("au-eq-save-hold", "app", cx);
                shown.click(CELL);
                shown.type_name("Night");
                for _ in 0..3 {
                    shown.key_down("enter");
                    shown.wait(30 * MS);
                }
                assert_eq!(shown.names(), ["Night"]);
                assert!(!shown.drawn(FORM) && shown.at_save_button());
                shown.cx.simulate_event(KeyUpEvent {
                    keystroke: Keystroke::parse("enter").unwrap(),
                });
                shown.press("enter");
                assert!(shown.drawn(FORM), "a press of its own");
            }

            #[gpui::test]
            fn a_refused_name_says_why_until_the_next_typing(cx: &mut TestAppContext) {
                let (mut shown, of) = Shown::with_curve("au-eq-save-err", "app", cx);
                let long = "a".repeat(MAX_NAME_CHARS + 1);
                for (name, why) in [
                    ("", "Type a name."),
                    ("   ", "Type a name."),
                    (long.as_str(), "Use at most 24 characters."),
                    ("rock", "Toolcrab already uses this name. Choose another."),
                    (
                        "Bass boost",
                        "Toolcrab already uses this name. Choose another.",
                    ),
                    ("saved", "Toolcrab already uses this name. Choose another."),
                    ("a\u{7}b", "The name has a hidden character. Type it again."),
                ] {
                    shown.click(CELL);
                    shown.section.update_in(shown.cx, |section, window, cx| {
                        section.eq_presets.set_typed(name, window, cx)
                    });
                    shown.draw();
                    shown.click(CONFIRM);
                    assert_eq!(shown.note().as_deref(), Some(why), "{name:?}");
                    assert_eq!(shown.names(), [""; 0], "{name:?}");
                    assert_eq!(shown.lit(of), ["custom"], "{name:?}");
                    shown.type_name("x");
                    assert_eq!(shown.note(), None, "{name:?}");
                    assert_eq!(shown.typed(), format!("{name}x"));
                    shown.press("enter");
                    shown.press("backspace");
                    assert_eq!(shown.note(), None, "{name:?}");
                    shown.press("escape");
                    for preset in shown.setup.handle.presets().list() {
                        shown.setup.handle.delete_preset(preset.id).unwrap();
                    }
                    shown.sync();
                }
                shown.click(CELL);
                shown.type_name(&long[1..]);
                shown.press("enter");
                assert_eq!(shown.names(), [&long[1..]], "24 characters");
            }

            #[gpui::test]
            fn the_thirteenth_preset_is_refused_but_one_can_be_replaced(cx: &mut TestAppContext) {
                let (mut shown, of) = Shown::with_curve("au-eq-save-full", "app", cx);
                for at in 1..MAX_PRESETS {
                    shown.preset(&format!("P{at}"), NIGHT);
                }
                shown.click(CELL);
                shown.type_name("Twelfth");
                shown.press("enter");
                assert_eq!(shown.names().len(), MAX_PRESETS);
                shown.set_curve(of, &CURVE);
                shown.click(CELL);
                shown.type_name("More");
                shown.press("enter");
                let full = "You have 12 presets. That is the limit. Delete one to save another.";
                assert_eq!(shown.note().as_deref(), Some(full));
                assert_eq!(shown.names().len(), MAX_PRESETS);
                shown.cx.simulate_keystrokes("shift-home");
                shown.type_name("P1");
                shown.press("enter");
                assert_ne!(shown.note().as_deref(), Some(full));
                shown.press("enter");
                assert_eq!(shown.lit(of), ["saved-1"]);
            }

            #[gpui::test]
            fn a_curve_made_flat_meanwhile_is_told_and_not_saved(cx: &mut TestAppContext) {
                for place in PLACES {
                    let (mut shown, of) = Shown::with_curve("au-eq-save-gone", place, cx);
                    shown.click(CELL);
                    shown.type_name("Night");
                    shown.set_curve(of, &[0; BANDS]);
                    assert!(shown.drawn(FORM), "{place}: the typed name stays");
                    shown.press("enter");
                    let why = shown.note();
                    assert_eq!(why.as_deref(), Some("Change the curve first"), "{place}");
                    assert_eq!(shown.names(), [""; 0], "{place}");
                }
            }

            #[gpui::test]
            fn a_refused_save_is_told_in_the_users_language(cx: &mut TestAppContext) {
                for place in ["app", "strip"] {
                    let (mut shown, _) = Shown::with_curve("au-eq-save-refused", place, cx);
                    shown.click(CELL);
                    shown.type_name("Night");
                    shown.stop_audio();
                    shown.press("enter");
                    let refused = t!("audio.equalizer.presets.refused");
                    assert_eq!(shown.note(), Some(refused), "{place}");
                    assert_eq!(shown.names(), [""; 0], "{place}");
                    shown.type_name("x");
                    assert_eq!(shown.typed(), "Nightx", "still in the field");
                    assert_eq!(shown.note(), None, "{place}");
                }
            }

            #[gpui::test]
            fn the_popover_closes_when_its_equalizer_goes_away(cx: &mut TestAppContext) {
                for place in PLACES {
                    let (mut shown, of) = Shown::with_curve("au-eq-save-left", place, cx);
                    shown.click(CELL);
                    shown.type_name("Night");
                    if of == MUSIC {
                        shown.leave(Leaves::AppGone, of);
                    } else {
                        shown.setup.handle.set_master_equalizer_on(false);
                        shown.sync();
                    }
                    assert!(!shown.drawn(FORM), "{place}");
                    assert!(shown.mixer_focused(), "{place}: the keys are not lost");
                    assert_eq!(shown.note(), None, "{place}");
                    assert!(
                        shown
                            .section
                            .read_with(shown.cx, |section, _| !section.eq_presets.open()),
                        "{place}: it does not open again when the equalizer is back"
                    );
                    shown.press("enter");
                    assert_eq!(shown.names(), [""; 0], "{place}");
                }
            }

            #[gpui::test]
            fn the_popover_closes_when_another_row_is_opened(cx: &mut TestAppContext) {
                let (mut shown, _) = Shown::with_curve("au-eq-save-row", "app", cx);
                shown.click(CELL);
                shown.type_name("Night");
                shown.open(Some(ExtraRow::MasterEqualizer));
                assert!(!shown.drawn(FORM));
                shown.open(Some(row_of(MUSIC)));
                assert!(!shown.drawn(FORM), "and stays closed");
            }

            #[gpui::test]
            fn the_cell_is_as_wide_as_the_chips_open_or_not(cx: &mut TestAppContext) {
                for (name, width) in [("au-eq-save-w", WIDE), ("au-eq-save-n", NARROW)] {
                    let mut shown = Shown::new(name, width, cx);
                    for (curve, open) in [([0; BANDS], false), (CURVE, false), (CURVE, true)] {
                        shown.set_curve(MUSIC, &curve);
                        if open {
                            shown.click(CELL);
                        }
                        assert_eq!(shown.drawn(FORM), open);
                        let cell = shown.cx.debug_bounds(CELL).expect("the cell");
                        let reset = shown.cx.debug_bounds(RESET).expect("a neighbour");
                        let wider = f32::from(cell.size.width - reset.size.width);
                        assert!(wider.abs() <= 0.5, "{width}, {open}: {wider}");
                        assert_eq!(cell.size.height, reset.size.height, "{width}, {open}");
                    }
                }
            }
        }

        mod edit {
            use super::*;
            use crate::ui::eq_presets::tests::{
                at_delete, at_edit_button, at_keep, at_list, at_rename, at_save_button,
            };

            const CELL: &str = "eq-edit-presets";
            const LIST: &str = "eq-edit-list";
            const SAVE_CELL: &str = "eq-save-preset";
            const SAVE_FORM: &str = "eq-save-form";
            const RENAME_NIGHT: &str = "eq-rename-1";
            const RENAME_DESK: &str = "eq-rename-2";
            const DELETE_NIGHT: &str = "eq-delete-1";
            const DELETE_DESK: &str = "eq-delete-2";
            const QUESTION: &str = "eq-delete-question";
            const KEEP: &str = "eq-delete-cancel";
            const CONFIRM_DELETE: &str = "eq-delete-confirm";
            const FIELD: &str = "eq-save-name";
            const CANCEL: &str = "eq-save-cancel";
            const CONFIRM: &str = "eq-save-confirm";

            impl Shown<'_> {
                fn at(&mut self, button: fn(&MixerSection, &Window) -> bool) -> bool {
                    let section = self.section.clone();
                    self.cx
                        .update(|window, cx| button(section.read(cx), window))
                }

                /// The preset on whose "Rename" the focus is.
                fn at_rename(&mut self) -> Option<u32> {
                    let section = self.section.clone();
                    self.cx
                        .update(|window, cx| at_rename(section.read(cx), window))
                }

                fn at_delete(&mut self) -> Option<u32> {
                    let section = self.section.clone();
                    self.cx
                        .update(|window, cx| at_delete(section.read(cx), window))
                }

                /// The bands and the points that play at strip `of`.
                fn played(&mut self, of: &str) -> ([i8; BANDS], EqPoints) {
                    let target = EqTarget::of_strip(of);
                    self.model.read_with(self.cx, |model, _| {
                        let shown = model.equalizer_shown(&target).unwrap();
                        (shown.bands, shown.points)
                    })
                }

                /// The press number `click_count` of a row of clicks on `id`.
                fn click_again(&mut self, id: &'static str, click_count: usize) {
                    let position = self.cx.debug_bounds(id).expect("a button").center();
                    self.cx.simulate_event(gpui::MouseDownEvent {
                        position,
                        button: gpui::MouseButton::Left,
                        modifiers: Modifiers::none(),
                        click_count,
                        first_mouse: false,
                    });
                    self.cx.simulate_event(gpui::MouseUpEvent {
                        position,
                        button: gpui::MouseButton::Left,
                        modifiers: Modifiers::none(),
                        click_count,
                    });
                    self.draw();
                }

                /// "Night" and "Desk" at `place`, with the line of "Night" open.
                fn renaming<'a>(
                    name: &str,
                    place: &str,
                    cx: &'a mut TestAppContext,
                ) -> (Shown<'a>, &'static str) {
                    let (mut shown, of, ..) = Shown::with_two(name, place, cx);
                    shown.click(CELL);
                    shown.click(RENAME_NIGHT);
                    assert!(shown.drawn(FIELD) && !shown.drawn(RENAME_NIGHT), "{place}");
                    (shown, of)
                }

                fn put_name(&mut self, name: &str) {
                    self.section.update_in(self.cx, |section, window, cx| {
                        section.eq_presets.set_typed(name, window, cx)
                    });
                    self.draw();
                }

                fn delete(&mut self, id: u32) {
                    self.setup.handle.delete_preset(id).unwrap();
                    self.sync();
                }
            }

            #[gpui::test]
            fn the_list_has_the_order_of_the_chips(cx: &mut TestAppContext) {
                for place in PLACES {
                    let (mut shown, of) =
                        Shown::at_place("au-eq-edit-order", place, points(&[]), cx);
                    let target = EqTarget::of_strip(of);
                    for count in [1, MAX_PRESETS] {
                        while shown.setup.handle.presets().list().len() < count {
                            let left = MAX_PRESETS - shown.setup.handle.presets().list().len();
                            shown.preset(&format!("P{left}"), NIGHT);
                        }
                        let chips: Vec<String> = shown.model.read_with(shown.cx, |model, _| {
                            let equalizer = model.equalizer_shown(&target).unwrap();
                            let chips = equalizer.chips(EqMode::Points, &model.presets);
                            let ids = chips.into_iter().map(|(chip, _)| chip.id());
                            ids.filter(|id| id.starts_with("saved-")).collect()
                        });
                        assert_eq!(chips.len(), count, "{place}");
                        shown.click(CELL);
                        let list = shown.cx.debug_bounds(LIST).expect("the list");
                        let mut above = list.top();
                        for chip in &chips {
                            let line = chip.replace("saved", "eq-edit-line").leak();
                            let line = shown.cx.debug_bounds(line).expect("a line");
                            assert!(line.top() > above, "{place}, {count}: {chip}");
                            above = line.top();
                        }
                        shown.press("escape");
                    }
                }
            }

            #[gpui::test]
            fn tab_goes_from_save_to_edit_and_enter_and_space_open_the_list(
                cx: &mut TestAppContext,
            ) {
                for place in PLACES {
                    let (mut shown, of, ..) = Shown::with_two("au-eq-edit-tab", place, cx);
                    shown.set_curve(of, &CURVE);
                    shown.click(SAVE_CELL);
                    shown.press("escape");
                    assert!(shown.at(at_save_button), "{place}");
                    shown.tab();
                    assert!(shown.at(at_edit_button), "{place}");
                    for key in ["enter", "space"] {
                        shown.press(key);
                        assert!(shown.drawn(LIST), "{place}: {key}");
                        shown.press("escape");
                        assert!(!shown.drawn(LIST), "{place}: {key}");
                    }
                }
            }

            #[gpui::test]
            fn escape_closes_only_the_list(cx: &mut TestAppContext) {
                for place in PLACES {
                    let (mut shown, ..) = Shown::with_two("au-eq-edit-esc", place, cx);
                    shown.click(CELL);
                    assert!(shown.drawn(LIST), "{place}");
                    shown.press("escape");
                    assert!(!shown.drawn(LIST), "{place}");
                    assert!(shown.at(at_edit_button), "{place}");
                    assert_eq!(shown.escapes(), 0, "{place}");
                    shown.press("escape");
                    assert_eq!(shown.escapes(), 1, "{place}: the next one goes on");
                }
            }

            #[gpui::test]
            fn no_key_of_the_mixer_works_in_the_list(cx: &mut TestAppContext) {
                for place in PLACES {
                    let (mut shown, of, ..) = Shown::with_two("au-eq-edit-keys", place, cx);
                    let state = |shown: &mut Shown| {
                        let app = music(&shown.setup);
                        (app.volume, app.muted, shown.choice(of), shown.arranged())
                    };
                    let before = state(&mut shown);
                    shown.click(CELL);
                    for key in ["left", "up", "alt-shift-down", "m", "r", "backspace"] {
                        shown.press(key);
                        assert_eq!(state(&mut shown), before, "{place}: {key}");
                        assert!(shown.drawn(LIST), "{place}: {key}");
                    }
                }
            }

            #[gpui::test]
            fn the_list_closes_with_the_last_preset_only(cx: &mut TestAppContext) {
                for place in PLACES {
                    for curve in [CURVE, [0; BANDS]] {
                        let (mut shown, of, night, desk) =
                            Shown::with_two("au-eq-edit-last", place, cx);
                        shown.set_curve(of, &curve);
                        shown.click(CELL);
                        shown.delete(night.id);
                        assert!(shown.drawn(LIST), "{place}: one is left");
                        assert!(!shown.drawn("eq-edit-line-1"), "{place}");
                        assert!(shown.drawn("eq-edit-line-2"), "{place}");
                        shown.delete(desk.id);
                        assert!(!shown.drawn(LIST) && !shown.drawn(CELL), "{place}");
                        assert!(shown.at(at_save_button), "{place}: {curve:?}");
                        shown.preset("Dusk", NIGHT);
                        assert!(shown.drawn(CELL) && !shown.drawn(LIST), "{place}");
                    }
                }
            }

            #[gpui::test]
            fn one_popover_is_open_at_a_time(cx: &mut TestAppContext) {
                let (mut shown, of, ..) = Shown::with_two("au-eq-edit-one", "app", cx);
                shown.set_curve(of, &CURVE);
                shown.click(CELL);
                for (button, open, closed) in [
                    (at_save_button as fn(&_, &_) -> _, SAVE_FORM, LIST),
                    (at_edit_button, LIST, SAVE_FORM),
                ] {
                    assert!(shown.drawn(closed), "{open}");
                    let mut tabs = 0;
                    while !shown.at(button) {
                        shown.tab();
                        tabs += 1;
                        assert!(tabs < 100, "{open}: Tab does not reach its cell");
                    }
                    shown.press("enter");
                    assert!(shown.drawn(open) && !shown.drawn(closed), "{open}");
                }
            }

            #[gpui::test]
            fn the_list_closes_when_its_equalizer_goes_away(cx: &mut TestAppContext) {
                let (mut shown, ..) = Shown::with_two("au-eq-edit-row", "app", cx);
                shown.click(CELL);
                shown.open(Some(ExtraRow::MasterEqualizer));
                assert!(!shown.drawn(LIST));
                shown.open(Some(row_of(MUSIC)));
                assert!(!shown.drawn(LIST), "and stays closed");
            }

            #[gpui::test]
            fn enter_and_save_rename_the_preset_and_its_chip(cx: &mut TestAppContext) {
                for place in PLACES {
                    let (mut shown, of) = Shown::renaming("au-eq-ren-save", place, cx);
                    assert_eq!(shown.typed(), "Night", "{place}");
                    shown.type_name("Dusk");
                    assert_eq!(shown.typed(), "Dusk", "{place}: the old name was selected");
                    assert_eq!(
                        shown.names(),
                        ["Night", "Desk"],
                        "{place}: not before Enter"
                    );
                    shown.press("enter");
                    assert_eq!(shown.names(), ["Dusk", "Desk"], "{place}");
                    let target = EqTarget::of_strip(of);
                    let on_chips = shown.model.read_with(shown.cx, |model, _| {
                        let equalizer = model.equalizer_shown(&target).unwrap();
                        let chips = equalizer.chips(EqMode::Points, &model.presets);
                        let labels = chips.iter().map(|(chip, _)| chip.label(&model.presets));
                        labels.filter(|label| label == "Dusk").count()
                    });
                    assert_eq!(on_chips, 1, "{place}");
                    assert!(shown.drawn(LIST) && !shown.drawn(FIELD), "{place}");
                    assert_eq!(shown.at_rename(), Some(1), "{place}");

                    shown.press("space");
                    assert_eq!(shown.typed(), "Dusk", "{place}: Space presses Rename");
                    shown.type_name("Dawn");
                    shown.click(CONFIRM);
                    assert_eq!(shown.names(), ["Dawn", "Desk"], "{place}");
                    assert_eq!(shown.at_rename(), Some(1), "{place}");
                    shown.press("enter");
                    assert!(shown.drawn(FIELD), "{place}: Enter presses Rename");
                }
            }

            #[gpui::test]
            fn escape_and_cancel_close_only_the_line(cx: &mut TestAppContext) {
                for place in PLACES {
                    let (mut shown, _) = Shown::renaming("au-eq-ren-esc", place, cx);
                    for tabs in 0..4 {
                        shown.type_name("Dusk");
                        for _ in 0..tabs {
                            shown.tab();
                        }
                        shown.press("escape");
                        assert!(shown.drawn(LIST) && !shown.drawn(FIELD), "{place}, {tabs}");
                        assert_eq!(shown.at_rename(), Some(1), "{place}, {tabs}");
                        shown.press("enter");
                        assert_eq!(shown.typed(), "Night", "{place}, {tabs}");
                    }
                    shown.type_name("Dusk");
                    shown.click(CANCEL);
                    assert!(shown.drawn(LIST) && !shown.drawn(FIELD), "{place}");
                    assert_eq!(shown.at_rename(), Some(1), "{place}");
                    assert_eq!(shown.names(), ["Night", "Desk"], "{place}");
                    shown.press("escape");
                    assert!(!shown.drawn(LIST), "{place}: the next one closes the list");
                    assert_eq!(shown.escapes(), 0, "{place}");
                }
            }

            #[gpui::test]
            fn a_held_key_does_one_thing(cx: &mut TestAppContext) {
                for key in ["escape", "enter"] {
                    let (mut shown, _) = Shown::renaming("au-eq-ren-hold", "app", cx);
                    for _ in 0..3 {
                        shown.key_down(key);
                        shown.wait(30 * MS);
                    }
                    shown.cx.simulate_event(KeyUpEvent {
                        keystroke: Keystroke::parse(key).unwrap(),
                    });
                    shown.draw();
                    assert!(shown.drawn(LIST) && !shown.drawn(FIELD), "{key}");
                    assert_eq!(shown.at_rename(), Some(1), "{key}");
                }
            }

            #[gpui::test]
            fn tab_goes_through_the_lines_and_the_open_one(cx: &mut TestAppContext) {
                let (mut shown, ..) = Shown::with_two("au-eq-ren-tab", "app", cx);
                shown.click(CELL);
                shown.tab();
                shown.press("enter");
                assert_eq!(shown.typed(), "Night", "the first line is the first stop");
                shown.press("escape");
                shown.tab();
                shown.press("enter");
                assert!(shown.drawn(QUESTION), "then its Delete");
                shown.press("escape");
                assert_eq!(shown.at_delete(), Some(1));
                shown.tab();
                shown.press("enter");
                assert_eq!(shown.typed(), "Desk", "then the second line");
                shown.type_name("Lamp");
                shown.tab();
                shown.press("space");
                assert!(!shown.drawn(FIELD), "Cancel comes after the field");
                assert_eq!(shown.names(), ["Night", "Desk"]);
                shown.press("enter");
                shown.type_name("Lamp");
                shown.tab();
                shown.tab();
                shown.press("space");
                assert_eq!(shown.names(), ["Night", "Lamp"], "then Save");
                assert_eq!(shown.at_rename(), Some(2));
            }

            #[gpui::test]
            fn a_refused_name_says_why_until_the_next_typing(cx: &mut TestAppContext) {
                let (mut shown, _) = Shown::renaming("au-eq-ren-err", "app", cx);
                let long = "a".repeat(MAX_NAME_CHARS + 1);
                for (name, why) in [
                    ("", "Type a name."),
                    (long.as_str(), "Use at most 24 characters."),
                    ("dESK", "You already have a preset with this name."),
                    ("rock", "Toolcrab already uses this name. Choose another."),
                ] {
                    for by_enter in [true, false] {
                        shown.put_name(name);
                        if by_enter {
                            shown.press("enter");
                        } else {
                            shown.click(CONFIRM);
                        }
                        assert_eq!(shown.note().as_deref(), Some(why), "{name:?}");
                        assert_eq!(shown.names(), ["Night", "Desk"], "{name:?}");
                        shown.type_name("x");
                        assert_eq!(shown.typed(), format!("{name}x"), "still in the field");
                        assert_eq!(shown.note(), None, "{name:?}");
                    }
                }
                shown.put_name("rock");
                shown.press("enter");
                shown.press("escape");
                shown.press("enter");
                assert_eq!(shown.note(), None, "opened again");
                shown.put_name(&long[1..]);
                shown.press("enter");
                assert_eq!(shown.names(), [&long[1..], "Desk"], "24 characters");
            }

            #[gpui::test]
            fn a_refused_rename_is_told_in_the_users_language(cx: &mut TestAppContext) {
                let (mut shown, _) = Shown::renaming("au-eq-ren-refused", "app", cx);
                shown.put_name("Late");
                shown.stop_audio();
                shown.press("enter");
                let refused = t!("audio.equalizer.presets.refused");
                assert_eq!(shown.note(), Some(refused));
                assert_eq!(shown.names(), ["Night", "Desk"]);
                shown.type_name("x");
                assert_eq!(shown.typed(), "Latex", "still in the field");
                assert_eq!(shown.note(), None);
            }

            #[gpui::test]
            fn its_own_name_is_no_error(cx: &mut TestAppContext) {
                let (mut shown, _) = Shown::renaming("au-eq-ren-same", "app", cx);
                for (typed, saved) in [("Night", "Night"), (" Night ", "Night"), ("nIGHT", "nIGHT")]
                {
                    shown.put_name(typed);
                    shown.press("enter");
                    assert_eq!(shown.note(), None, "{typed:?}");
                    assert!(!shown.drawn(FIELD), "{typed:?}");
                    assert_eq!(shown.names(), [saved, "Desk"], "{typed:?}");
                    shown.press("enter");
                }
            }

            #[gpui::test]
            fn no_key_of_the_mixer_works_in_an_open_line(cx: &mut TestAppContext) {
                for place in PLACES {
                    let (mut shown, of) = Shown::renaming("au-eq-ren-keys", place, cx);
                    let state = |shown: &mut Shown| {
                        let app = music(&shown.setup);
                        (app.volume, app.muted, shown.choice(of), shown.arranged())
                    };
                    let before = state(&mut shown);
                    shown.type_name("mr");
                    assert_eq!(shown.typed(), "mr", "{place}");
                    for key in ["left", "right", "up", "down", "alt-shift-up", "end"] {
                        shown.press(key);
                        assert_eq!(state(&mut shown), before, "{place}: {key}");
                    }
                    shown.press("backspace");
                    assert_eq!(shown.typed(), "m", "{place}");
                    shown.press("space");
                    assert!(shown.drawn(FIELD), "{place}: Space is a letter");
                    for button in ["cancel", "save"] {
                        shown.tab();
                        for key in ["m", "r", "backspace", "left", "up"] {
                            shown.press(key);
                            assert_eq!(state(&mut shown), before, "{place}: {key} on {button}");
                        }
                    }
                    shown.click(CONFIRM);
                    assert_eq!(shown.names(), ["m", "Desk"], "{place}");
                    assert_eq!(state(&mut shown), before, "{place}: saved");
                }
            }

            #[gpui::test]
            fn one_line_is_open_at_a_time(cx: &mut TestAppContext) {
                let (mut shown, _) = Shown::renaming("au-eq-ren-one", "app", cx);
                shown.put_name("rock");
                shown.press("enter");
                assert!(shown.note().is_some());
                shown.click(RENAME_DESK);
                assert!(shown.drawn(RENAME_NIGHT) && !shown.drawn(RENAME_DESK));
                assert_eq!((shown.typed().as_str(), shown.note()), ("Desk", None));
                shown.type_name("Lamp");
                shown.press("enter");
                assert_eq!(shown.names(), ["Night", "Lamp"]);
                assert_eq!(shown.at_rename(), Some(2));

                shown.click(RENAME_NIGHT);
                shown.press("escape");
                shown.press("escape");
                shown.click(CELL);
                assert!(!shown.drawn(FIELD), "opened again, no line is open");
            }

            #[gpui::test]
            fn a_double_click_on_save_does_not_open_the_line_below(cx: &mut TestAppContext) {
                let (mut shown, _) = Shown::renaming("au-eq-ren-twice", "app", cx);
                shown.click(CANCEL);
                for (click_count, opens) in [(2, false), (1, true)] {
                    shown.click_again(RENAME_DESK, click_count);
                    assert_eq!(shown.drawn(FIELD), opens, "{click_count}");
                }
            }

            #[gpui::test]
            fn an_open_line_closes_when_its_preset_is_deleted(cx: &mut TestAppContext) {
                let (mut shown, _) = Shown::renaming("au-eq-ren-gone", "app", cx);
                shown.type_name("Dusk");
                shown.preset("Third", NIGHT);
                shown.delete(2);
                assert!(shown.drawn(FIELD), "another one went");
                assert_eq!(shown.typed(), "Dusk");
                shown.delete(1);
                assert!(shown.drawn(LIST) && !shown.drawn(FIELD));
                shown.press("escape");
                assert!(!shown.drawn(LIST), "the list has the keys");
                assert_eq!(shown.names(), ["Third"]);
            }

            #[gpui::test]
            fn the_list_keeps_the_focus_when_the_preset_under_it_is_deleted(
                cx: &mut TestAppContext,
            ) {
                for place in PLACES {
                    for line_open in [false, true] {
                        let at = format!("{place}, another line open: {line_open}");
                        let (mut shown, of) = Shown::renaming("au-eq-ren-lost", place, cx);
                        let gone = if line_open {
                            for _ in 0..3 {
                                shown.tab();
                            }
                            2
                        } else {
                            shown.press("escape");
                            assert_eq!(shown.at_rename(), Some(1), "{at}");
                            1
                        };
                        let state = |shown: &mut Shown| {
                            let app = music(&shown.setup);
                            (app.volume, app.muted, shown.choice(of), shown.arranged())
                        };
                        let before = state(&mut shown);
                        assert!(!shown.at(at_list), "{at}: a button has the focus");
                        shown.delete(gone);
                        assert!(!shown.mixer_focused(), "{at}");
                        assert!(shown.at(at_list), "{at}");
                        assert_eq!(shown.drawn(FIELD), line_open, "{at}");
                        shown.wait(FOCUS_GUARD + MS);
                        for key in ["m", "r", "backspace", "left", "up"] {
                            shown.press(key);
                            assert_eq!(state(&mut shown), before, "{at}: {key}");
                        }
                        if line_open {
                            shown.press("escape");
                            assert!(shown.drawn(LIST) && !shown.drawn(FIELD), "{at}");
                        }
                        shown.press("escape");
                        assert!(!shown.drawn(LIST), "{at}");
                        assert!(shown.at(at_edit_button), "{at}");
                        assert_eq!(shown.escapes(), 0, "{at}");
                    }
                }
            }

            #[gpui::test]
            fn a_chip_that_goes_gives_the_focus_to_the_mixer_not_to_the_open_list(
                cx: &mut TestAppContext,
            ) {
                for place in PLACES {
                    for gone in [2, 1] {
                        let at = format!("{place}, chip {gone}");
                        let (mut shown, of, night, desk) =
                            Shown::with_two("au-eq-edit-chip", place, cx);
                        shown.set_curve(of, &CURVE);
                        shown.click(CELL);
                        let mut tabs = 0;
                        while !shown.at(at_save_button) {
                            shown.tab();
                            tabs += 1;
                            assert!(tabs < 100, "{at}: Tab does not leave the list");
                        }
                        for _ in gone..=2 {
                            shown.cx.update(|window, cx| window.focus_prev(cx));
                        }
                        shown.press("enter");
                        let preset = if gone == 1 { &night } else { &desk };
                        assert_eq!(shown.choice(of).0, choice(preset), "{at}: on its chip");
                        assert!(shown.drawn(LIST) && !shown.mixer_focused(), "{at}");
                        shown.delete(gone);
                        assert!(shown.drawn(LIST), "{at}");
                        assert!(shown.mixer_focused(), "{at}");
                        assert!(!shown.at(at_list), "{at}");
                    }
                }
            }

            #[gpui::test]
            fn a_click_on_a_name_keeps_the_keys_in_the_list(cx: &mut TestAppContext) {
                for count in [1, 2, MAX_PRESETS] {
                    let mut shown = Shown::list_of("au-eq-list-name", count, 2000.0, cx);
                    let line = format!("eq-edit-line-{count}").leak();
                    let line = shown.cx.debug_bounds(line).expect("a line");
                    let name = point(line.left() + px(10.0), line.center().y);
                    shown.cx.simulate_click(name, Modifiers::none());
                    for _ in 0..2 {
                        shown.sync();
                        assert!(!shown.mixer_focused(), "{count}");
                    }
                    shown.wait(FOCUS_GUARD + MS);
                    shown.press("m");
                    assert!(!music(&shown.setup).muted, "{count}");
                    shown.press("escape");
                    assert!(!shown.drawn(LIST), "{count}");
                    assert!(shown.at(at_edit_button), "{count}");
                    assert_eq!(shown.escapes(), 0, "{count}");
                }
            }

            /// The heights of the main window at its smallest and of the smallest tray popover.
            const SMALL_WINDOWS: [f32; 2] = [tokens::WINDOW_MIN_HEIGHT, tokens::MIN_PANEL_HEIGHT];
            /// The popover's padding and the least space around it, above and below the list.
            const AROUND_LIST: f32 = 40.0;

            impl Shown<'_> {
                /// The open list with `count` presets in a window of `height`.
                fn list_of<'a>(
                    name: &str,
                    count: usize,
                    height: f32,
                    cx: &'a mut TestAppContext,
                ) -> Shown<'a> {
                    let mut shown = Shown::new(name, WIDE, cx);
                    for number in 1..=count {
                        shown.preset(&format!("P{number}"), NIGHT);
                    }
                    shown.resize(2000.0);
                    shown.click(CELL);
                    shown.resize(height);
                    shown
                }

                fn resize(&mut self, height: f32) {
                    self.cx.simulate_resize(gpui::size(px(WIDE), px(height)));
                    self.draw();
                }

                fn list_height(&mut self) -> f32 {
                    f32::from(self.cx.debug_bounds(LIST).expect("the list").size.height)
                }

                /// `id` is whole inside the list, and the list inside the window of `height`.
                fn in_sight(&mut self, id: &'static str, height: f32) -> bool {
                    let list = self.cx.debug_bounds(LIST).expect("the list");
                    let part = self.cx.debug_bounds(id).expect(id);
                    assert!(
                        list.top() >= px(0.0) && list.bottom() <= px(height),
                        "{list:?}"
                    );
                    // Layout rounds to whole pixels.
                    part.top() >= list.top() - px(0.5) && part.bottom() <= list.bottom() + px(0.5)
                }
            }

            #[gpui::test]
            fn the_list_is_as_high_as_its_lines_until_the_window_is_too_small(
                cx: &mut TestAppContext,
            ) {
                let mut natural = Vec::new();
                for count in [1, 3, MAX_PRESETS] {
                    let mut shown = Shown::list_of("au-eq-list-high", count, 2000.0, cx);
                    let whole = shown.list_height();
                    for (room, height) in [(1.0, whole), (0.0, whole), (-1.0, whole - 1.0)] {
                        shown.resize(whole + AROUND_LIST + room);
                        assert_eq!(shown.list_height(), height, "{count}: {room}");
                    }
                    shown.resize(tokens::WINDOW_MIN_HEIGHT);
                    let limit = tokens::WINDOW_MIN_HEIGHT - AROUND_LIST;
                    assert_eq!(shown.list_height(), whole.min(limit), "{count}");
                    natural.push(whole);
                }
                let line = (natural[1] - natural[0]) / 2.0;
                assert!(line >= BALANCE_ROW_HEIGHT, "{natural:?}");
            }

            #[gpui::test]
            fn a_full_list_keeps_the_component_s_margin_to_both_edges_of_the_window(
                cx: &mut TestAppContext,
            ) {
                let (padding, margin) = (12.0, 8.0);
                let height = tokens::MIN_PANEL_HEIGHT;
                let mut shown = Shown::list_of("au-eq-list-margin", MAX_PRESETS, height, cx);
                let list = shown.cx.debug_bounds(LIST).expect("the list");
                assert_eq!(f32::from(list.top()) - padding, margin, "{list:?}");
                let below = height - (f32::from(list.bottom()) + padding);
                assert_eq!(below, margin, "{list:?}");
                shown.cx.simulate_event(gpui::ScrollEvent {
                    position: list.center(),
                    delta: gpui::ScrollDelta::Pixels(point(px(0.0), px(-5_000.0))),
                    ..Default::default()
                });
                shown.draw();
                let last = shown.cx.debug_bounds("eq-edit-line-12").expect("a line");
                let off = f32::from(last.bottom() - list.bottom()).abs();
                assert!(off <= 0.5, "{last:?}, {list:?}");
            }

            #[gpui::test]
            fn the_last_line_opens_in_sight_with_its_error_and_buttons(cx: &mut TestAppContext) {
                for height in SMALL_WINDOWS {
                    let mut shown = Shown::list_of("au-eq-list-end", MAX_PRESETS, height, cx);
                    let limit = height - AROUND_LIST;
                    let (rename, delete) = ("eq-rename-12", "eq-delete-12");
                    let small = height == tokens::MIN_PANEL_HEIGHT;
                    assert_eq!(shown.in_sight(rename, height), !small, "{height}");
                    for _ in 0..2 * MAX_PRESETS - 1 {
                        shown.tab();
                    }
                    assert!(
                        shown.in_sight(rename, height),
                        "{height}: the focus is there"
                    );
                    shown.press("enter");
                    for part in [FIELD, CANCEL, CONFIRM] {
                        assert!(shown.in_sight(part, height), "{height}: {part}");
                    }
                    shown.type_name("P1");
                    shown.press("enter");
                    assert!(shown.note().is_some(), "{height}: a taken name");
                    let note = shown.cx.debug_bounds("eq-save-note").expect("the error");
                    let one_line = shown.cx.update(|window, _| window.line_height());
                    assert!(note.size.height > one_line, "{height}: on two lines");
                    for part in [FIELD, "eq-save-note", CANCEL, CONFIRM] {
                        assert!(
                            shown.in_sight(part, height),
                            "{height}: {part} with the error"
                        );
                    }
                    assert_eq!(shown.list_height(), limit, "{height}: it scrolls");
                    shown.press("escape");
                    assert!(shown.in_sight(rename, height), "{height}: closed");
                    shown.click(delete);
                    for part in [QUESTION, KEEP, CONFIRM_DELETE] {
                        assert!(shown.in_sight(part, height), "{height}: {part}");
                    }
                }
            }

            #[gpui::test]
            fn the_window_frame_takes_its_room_from_the_list(cx: &mut TestAppContext) {
                let height = tokens::MIN_PANEL_HEIGHT;
                let mut shown = Shown::list_of("au-eq-list-frame", MAX_PRESETS, height, cx);
                for frame in [0.0, 1.0, 12.0, 30.0] {
                    shown
                        .cx
                        .update(|window, _| window.set_client_inset(px(frame)));
                    shown.sync();
                    let left = height - AROUND_LIST - 2.0 * frame;
                    assert_eq!(shown.list_height(), left, "{frame}");
                }
            }

            #[gpui::test]
            fn the_lines_are_as_wide_as_the_list_and_stand_evenly_under_its_heading(
                cx: &mut TestAppContext,
            ) {
                for height in [2000.0, tokens::MIN_PANEL_HEIGHT] {
                    let mut shown = Shown::list_of("au-eq-list-even", MAX_PRESETS, height, cx);
                    let mut bounds = |id| shown.cx.debug_bounds(id).expect(id);
                    let (list, first) = (bounds(LIST), bounds("eq-edit-line-1"));
                    let second = bounds("eq-edit-line-2");
                    let delete = bounds("eq-delete-1");
                    let off = |a: gpui::Pixels, b: gpui::Pixels| f32::from(a - b).abs();
                    assert!(off(first.left(), list.left()) <= 0.5, "{first:?}, {list:?}");
                    assert!(
                        off(first.right(), list.right()) <= 0.5,
                        "{first:?}, {list:?}"
                    );
                    assert!(
                        off(delete.right(), list.right()) <= 0.5,
                        "{delete:?}, {list:?}"
                    );

                    let between_rows = f32::from(second.top() - first.top()) - BALANCE_ROW_HEIGHT;
                    shown.click("eq-rename-1");
                    shown.put_name("");
                    shown.press("enter");
                    assert_eq!(shown.note(), Some("Type a name.".into()));
                    let text = shown.cx.debug_bounds(NOTE).expect("the error").size.height;
                    let under_heading = f32::from(first.top() - list.top() - text);
                    let above_row = under_heading + between_rows / 2.0;
                    assert!((above_row - between_rows).abs() < 1.0, "{above_row}");
                }
            }

            #[gpui::test]
            fn the_focus_is_in_sight_while_another_line_is_open_and_after_it_closes(
                cx: &mut TestAppContext,
            ) {
                let height = tokens::MIN_PANEL_HEIGHT;
                let mut shown = Shown::list_of("au-eq-list-away", MAX_PRESETS, height, cx);
                shown.click("eq-rename-1");
                assert!(shown.in_sight(FIELD, height));
                let mut tabs = 0;
                for (stop, button) in [
                    (3, "eq-rename-2"),
                    (11, "eq-rename-6"),
                    (24, "eq-delete-12"),
                ] {
                    while tabs < stop {
                        shown.tab();
                        tabs += 1;
                    }
                    assert!(shown.in_sight(button, height), "{button}");
                }
                assert!(!shown.in_sight(FIELD, height), "the open line is far above");
                shown.press("escape");
                assert!(!shown.drawn(FIELD));
                assert_eq!(shown.at_rename(), Some(1));
                assert!(shown.in_sight("eq-rename-1", height), "closed");
            }

            #[gpui::test]
            fn a_held_escape_closes_the_popover_and_nothing_around_the_mixer(
                cx: &mut TestAppContext,
            ) {
                for place in PLACES {
                    for (cell, form) in [(CELL, LIST), (SAVE_CELL, SAVE_FORM)] {
                        let at = format!("{place}, {form}");
                        let (mut shown, of, ..) = Shown::with_two("au-eq-esc-held", place, cx);
                        shown.set_curve(of, &CURVE);
                        shown.click(cell);
                        assert!(shown.drawn(form), "{at}");
                        for _ in 0..4 {
                            shown.key_down("escape");
                            shown.wait(30 * MS);
                        }
                        assert!(!shown.drawn(form), "{at}");
                        assert_eq!(shown.escapes(), 0, "{at}");
                        shown.cx.simulate_event(KeyUpEvent {
                            keystroke: Keystroke::parse("escape").unwrap(),
                        });
                        shown.press("escape");
                        assert_eq!(shown.escapes(), 1, "{at}: the next press goes on");
                    }
                }
            }

            #[gpui::test]
            fn the_question_starts_on_cancel_and_no_deletes_nothing(cx: &mut TestAppContext) {
                for place in PLACES {
                    let (mut shown, ..) = Shown::with_two("au-eq-del-no", place, cx);
                    shown.click(CELL);
                    shown.click(DELETE_NIGHT);
                    for no in ["enter", "space", "escape", "escape on Delete", "click"] {
                        assert!(shown.drawn(QUESTION), "{place}: {no}");
                        assert!(!shown.drawn(DELETE_NIGHT), "{place}: {no}");
                        assert!(shown.at(at_keep), "{place}: {no}");
                        match no {
                            "click" => shown.click(KEEP),
                            "escape on Delete" => {
                                shown.tab();
                                assert!(!shown.at(at_keep), "{place}");
                                shown.press("escape");
                            }
                            key => shown.press(key),
                        }
                        assert!(shown.drawn(LIST) && !shown.drawn(QUESTION), "{place}: {no}");
                        assert_eq!(shown.at_delete(), Some(1), "{place}: {no}");
                        assert_eq!(shown.names(), ["Night", "Desk"], "{place}: {no}");
                        shown.press(if no == "enter" { "space" } else { "enter" });
                    }
                    shown.press("escape");
                    shown.press("escape");
                    assert!(!shown.drawn(LIST), "{place}: the next one closes the list");
                    assert_eq!(shown.escapes(), 0, "{place}");
                }
            }

            #[gpui::test]
            fn a_deleted_preset_leaves_its_sound_as_the_custom_curve(cx: &mut TestAppContext) {
                for place in PLACES {
                    for (id, chip, line, button) in [
                        (1, "eq-chip-saved-1", "eq-edit-line-1", DELETE_NIGHT),
                        (2, "eq-chip-saved-2", "eq-edit-line-2", DELETE_DESK),
                    ] {
                        let (mut shown, of, ..) = Shown::with_two("au-eq-del-yes", place, cx);
                        shown.click(chip);
                        assert_eq!(shown.lit(of), [format!("saved-{id}")], "{place}");
                        let sound = shown.played(of);
                        assert!(sound != ([0; BANDS], points(&[])), "{place}");
                        shown.click(CELL);
                        shown.click(button);
                        assert_eq!(shown.names().len(), 2, "{place}: not before the answer");
                        shown.click(CONFIRM_DELETE);
                        let left = if id == 1 { "Desk" } else { "Night" };
                        assert_eq!(shown.names(), [left], "{place}");
                        assert!(shown.drawn(LIST) && !shown.drawn(QUESTION), "{place}");
                        assert!(!shown.drawn(line) && !shown.drawn(chip), "{place}: {id}");
                        assert_eq!(shown.lit(of), ["custom"], "{place}: {id}");
                        assert_eq!(shown.played(of), sound, "{place}: {id}");
                    }
                }
            }

            #[gpui::test]
            fn the_focus_goes_to_the_next_line_after_a_delete(cx: &mut TestAppContext) {
                for place in PLACES {
                    let (mut shown, of, ..) = Shown::with_two("au-eq-del-focus", place, cx);
                    shown.preset("Third", NIGHT);
                    shown.preset("Fourth", NIGHT);
                    shown.set_curve(of, &CURVE);
                    shown.click(CELL);
                    for (button, key, left, focus) in [
                        (
                            DELETE_DESK,
                            "enter",
                            vec!["Night", "Third", "Fourth"],
                            Some(3),
                        ),
                        ("eq-delete-4", "space", vec!["Night", "Third"], Some(3)),
                        (DELETE_NIGHT, "enter", vec!["Third"], Some(3)),
                        ("eq-delete-3", "enter", vec![], None),
                    ] {
                        shown.click(button);
                        assert!(shown.at(at_keep), "{place}: {left:?}");
                        shown.tab();
                        shown.press(key);
                        assert_eq!(shown.names(), left, "{place}: Delete comes after Cancel");
                        assert_eq!(shown.at_delete(), focus, "{place}: {left:?}");
                        assert_eq!(shown.drawn(LIST), focus.is_some(), "{place}: {left:?}");
                    }
                    assert!(!shown.drawn(CELL), "{place}");
                    assert!(shown.at(at_save_button), "{place}");
                }
            }

            #[gpui::test]
            fn a_question_and_a_name_field_are_not_open_together(cx: &mut TestAppContext) {
                let (mut shown, ..) = Shown::with_two("au-eq-del-one", "app", cx);
                shown.click(CELL);
                shown.click(DELETE_NIGHT);
                shown.click(RENAME_DESK);
                assert!(shown.drawn(FIELD) && !shown.drawn(QUESTION));
                assert_eq!(shown.typed(), "Desk");
                shown.type_name("Lamp");
                shown.click(DELETE_NIGHT);
                assert!(shown.drawn(QUESTION) && !shown.drawn(FIELD));
                assert!(shown.at(at_keep));
                shown.click(DELETE_DESK);
                assert!(shown.drawn(DELETE_NIGHT) && !shown.drawn(DELETE_DESK));
                shown.press("escape");
                assert_eq!(shown.at_delete(), Some(2));
                assert_eq!(shown.names(), ["Night", "Desk"], "nothing saved or deleted");
            }

            #[gpui::test]
            fn a_double_click_does_not_ask_or_answer(cx: &mut TestAppContext) {
                let (mut shown, ..) = Shown::with_two("au-eq-del-twice", "app", cx);
                shown.click(CELL);
                shown.click_again(DELETE_NIGHT, 2);
                assert!(!shown.drawn(QUESTION));
                shown.click_again(DELETE_NIGHT, 1);
                assert!(shown.drawn(QUESTION));
                shown.click_again(CONFIRM_DELETE, 2);
                assert_eq!(shown.names(), ["Night", "Desk"]);
                shown.click_again(CONFIRM_DELETE, 1);
                assert_eq!(shown.names(), ["Desk"]);
            }

            #[gpui::test]
            fn both_cancels_and_save_take_no_later_click_of_a_row(cx: &mut TestAppContext) {
                let (mut shown, ..) = Shown::with_two("au-eq-cancel-twice", "app", cx);
                shown.click(CELL);
                for (open, cancel, asks) in [
                    (DELETE_NIGHT, KEEP, QUESTION),
                    (RENAME_NIGHT, CANCEL, FIELD),
                ] {
                    shown.click(open);
                    for click_count in [2, 3] {
                        shown.click_again(cancel, click_count);
                        assert!(shown.drawn(asks), "{cancel}: {click_count}");
                    }
                    shown.click_again(cancel, 1);
                    assert!(!shown.drawn(asks), "{cancel}: a click of its own");
                }
                shown.click(RENAME_NIGHT);
                shown.type_name("Dusk");
                for click_count in [2, 3] {
                    shown.click_again(CONFIRM, click_count);
                    assert_eq!(shown.names(), ["Night", "Desk"], "{click_count}");
                }
                shown.click_again(CONFIRM, 1);
                assert!(shown.names().iter().all(|name| name != "Night"));
            }

            #[gpui::test]
            fn a_double_click_on_the_last_delete_moves_no_slider(cx: &mut TestAppContext) {
                for place in PLACES {
                    let (mut shown, of) = Shown::at_place("au-eq-del-dbl", place, points(&[]), cx);
                    let mut over_a_slider = false;
                    for part in PARTS {
                        let id = shown.preset("Night", NIGHT).id;
                        shown.set_curve(of, &HIGH);
                        shown.click(CELL);
                        shown.click(format!("eq-delete-{id}").leak());
                        let at = shown.double_click_button(CONFIRM_DELETE, part);
                        assert_eq!(shown.names(), [""; 0], "{place}, {part}");
                        assert!(!shown.drawn(LIST), "{place}, {part}");
                        let sliders = shown.sliders().map(|db| db as i64);
                        assert_eq!(sliders, HIGH, "{place}, {part}");
                        assert_eq!(shown.lit(of), ["custom"], "{place}, {part}");
                        over_a_slider |= shown.click_moves_a_slider(at);
                    }
                    assert!(over_a_slider, "{place}");
                }
            }

            #[gpui::test]
            fn a_double_click_on_the_last_delete_adds_no_point(cx: &mut TestAppContext) {
                for place in PLACES {
                    let set = points(&[(15000.0, 11.0)]);
                    let (mut shown, of) = Shown::at_place("au-eq-del-pts", place, set, cx);
                    shown.preset("Night", NIGHT);
                    shown.click(CELL);
                    shown.click(DELETE_NIGHT);
                    let at = shown.place_on(CONFIRM_DELETE, 0.5);
                    shown.press("escape");
                    shown.press("escape");
                    shown.down(at);
                    shown.up(at);
                    shown.click(CELL);
                    shown.click(DELETE_NIGHT);
                    assert_eq!(
                        shown.double_click_button(CONFIRM_DELETE, 0.5),
                        at,
                        "{place}"
                    );
                    assert_eq!(shown.names(), [""; 0], "{place}");
                    assert_eq!(shown.choice(of).1, set, "{place}");
                    shown.double_click(at);
                    shown.sync();
                    assert_ne!(shown.choice(of).1, set, "{place}: the graph is there");
                }
            }

            #[gpui::test]
            fn a_refused_delete_says_why_under_the_question(cx: &mut TestAppContext) {
                let (mut shown, ..) = Shown::with_two("au-eq-del-err", "app", cx);
                shown.click(CELL);
                shown.click(DELETE_NIGHT);
                assert_eq!(shown.note(), None);
                shown.setup.handle.delete_preset(1).unwrap();
                shown.click(CONFIRM_DELETE);
                let gone = "This preset does not exist any more.";
                assert_eq!(shown.note().as_deref(), Some(gone));
                assert_eq!(shown.names(), ["Desk"]);
                shown.sync();
                assert!(shown.drawn(LIST) && !shown.drawn(QUESTION));
            }

            #[gpui::test]
            fn a_refused_delete_is_told_in_the_users_language(cx: &mut TestAppContext) {
                let (mut shown, ..) = Shown::with_two("au-eq-del-refused", "app", cx);
                shown.click(CELL);
                shown.click(DELETE_NIGHT);
                shown.stop_audio();
                shown.click(CONFIRM_DELETE);
                let refused = t!("audio.equalizer.presets.refused");
                assert_eq!(shown.note(), Some(refused));
                assert!(shown.drawn(QUESTION), "the question stays");
                assert_eq!(shown.names(), ["Night", "Desk"]);
            }

            #[gpui::test]
            fn the_list_fits_the_narrowest_panel(cx: &mut TestAppContext) {
                let mut shown = Shown::new("au-eq-del-narrow", NARROW, cx);
                shown.preset(LONG, NIGHT);
                shown.click(CELL);
                let list = shown.cx.debug_bounds(LIST).expect("the list");
                let delete = shown.cx.debug_bounds(DELETE_NIGHT).expect("a button");
                assert!(f32::from(list.left()) >= 12.0, "{list:?}");
                assert!(f32::from(list.right()) <= NARROW - 12.0, "{list:?}");
                assert!(delete.right() <= list.right(), "{delete:?}");
            }
        }
    }
}
