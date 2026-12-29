//! The dictation's quick-strip button: starts and stops a dictation the way the section's button
//! does in a panel, and while the setup is not finished carries a warning dot and opens the
//! section, where the steps are.

use gpui::prelude::*;
use gpui::{App, Context, Entity, Subscription, Window, div, px};
use gpui_component::{ActiveTheme, Disableable};
use serde_json::json;
use toolcrab_core::Command;
use toolcrab_ui::clicks::OnFirstClick;
use toolcrab_ui::feature::{Action, Run};
use toolcrab_ui::{Lucide, QuickItem, QuickShape, ShowSection, host, tokens};

use super::DictationModel;
use super::logic::{QuickButton, quick_button, quick_tooltip};
use super::panel;
use super::section::{has_hotkeys, steps, toggle_from};
use crate::ID;
use crate::commands::TOGGLE;

/// Its id in `[popover] quick` and `[island] quick`.
pub const QUICK_ID: &str = "dictation.dictate";

const DOT: f32 = 6.0;

pub fn quick_item(
    model: Entity<DictationModel>,
    show_section: ShowSection,
    cx: &mut App,
) -> QuickItem {
    let view = cx.new(|cx| QuickDictate::new(model, show_section, cx));
    QuickItem {
        id: QUICK_ID,
        title_key: toolcrab_ui::key!("dictation.quick.title"),
        view: view.into(),
        shape: QuickShape::TOGGLE,
    }
}

/// Starting or stopping a dictation as one action, while the button would do it.
pub fn actions(model: &Entity<DictationModel>, cx: &App) -> Vec<Action> {
    action(quick_button(model.read(cx).phase, &steps(cx)))
        .into_iter()
        .collect()
}

fn icon(button: QuickButton) -> Lucide {
    if button == QuickButton::Stop {
        Lucide::Square
    } else {
        Lucide::MicAudioLines
    }
}

/// The action for `button`; none while the setup is open (the section's own action leads
/// there) or a text is awaited.
fn action(button: QuickButton) -> Option<Action> {
    matches!(button, QuickButton::Dictate | QuickButton::Stop).then(|| Action {
        id: TOGGLE.into(),
        title: quick_tooltip(button, None).into(),
        icon: icon(button),
        toggle: None,
        run: Run::Command(Command::new(TOGGLE, json!({}))),
    })
}

struct QuickDictate {
    model: Entity<DictationModel>,
    show_section: ShowSection,
    _model: Subscription,
}

impl QuickDictate {
    fn new(
        model: Entity<DictationModel>,
        show_section: ShowSection,
        cx: &mut Context<Self>,
    ) -> Self {
        let observed = cx.observe(&model, |_, _, cx| cx.notify());
        Self {
            model,
            show_section,
            _model: observed,
        }
    }
}

impl Render for QuickDictate {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let button = quick_button(self.model.read(cx).phase, &steps(cx));
        let key = has_hotkeys().then(|| panel::hotkey(cx)).flatten();
        let toggle = toolcrab_ui::quick_toggle(
            "quick-dictation",
            icon(button),
            button == QuickButton::Stop,
            button == QuickButton::Stop,
            quick_tooltip(button, key.as_deref()),
        )
        .debug_selector(|| "quick-dictation".into())
        .disabled(button == QuickButton::Transcribing);
        let (model, show_section) = (self.model.clone(), self.show_section.clone());
        let toggle = toggle.on_first_click(move |_, window, cx| {
            if button == QuickButton::Setup {
                if !show_section(ID, window, cx) {
                    host::show_tool(ID, cx);
                }
            } else {
                let done = Box::new(|_, _: &mut App| {});
                toggle_from(host::QUICK_STRIP, model.clone(), done, cx);
            }
        });
        let warning = cx.theme().warning;
        div()
            .relative()
            .child(toggle)
            .when(button == QuickButton::Setup, |item| {
                item.child(
                    div()
                        .absolute()
                        .top(px(tokens::QUICK_GAP / 2.0))
                        .right(px(tokens::QUICK_GAP / 2.0))
                        .size(px(DOT))
                        .rounded_full()
                        .bg(warning),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;
    use std::time::Duration;

    use gpui::{Global, TestAppContext};
    use toolcrab_core::Feature;
    use toolcrab_ui::Presentation;
    use toolcrab_ui::feature::{FeatureUi, HasUi};
    use toolcrab_ui::host::Host;
    use toolcrab_ui::testing::{check_actions, quiet_host};

    use super::super::sending::testing::{click_at, install, middle};
    use super::*;
    use crate::service::testing::rig;
    use crate::ui::contract::DictationUi;
    use crate::ui::panel::Phase;

    /// The commands sent, and how often the panels were closed.
    #[derive(Default)]
    struct Seen(Vec<String>, usize);

    impl Global for Seen {}

    #[gpui::test]
    fn the_action_leaves_the_panels_before_it_toggles_and_tells_the_result(
        cx: &mut TestAppContext,
    ) {
        for (from, closed, accepted) in [
            (Presentation::Popover, 1, true),
            (Presentation::Island, 1, false),
            (Presentation::Window, 0, true),
            (Presentation::Window, 0, false),
        ] {
            let told = Rc::new(Cell::new(None));
            let model = cx.update(|cx| {
                cx.set_global(Seen::default());
                cx.set_global(Host {
                    leaves_panels: |name| name == TOGGLE,
                    close_panels: |cx| cx.global_mut::<Seen>().1 += 1,
                    dispatch: if accepted {
                        |command, cx| {
                            cx.global_mut::<Seen>().0.push(command.name);
                            true
                        }
                    } else {
                        |command, cx| {
                            cx.global_mut::<Seen>().0.push(command.name);
                            false
                        }
                    },
                    ..quiet_host()
                });
                let model = DictationModel::new(Default::default(), cx);
                cx.set_global(DictationUi(model.clone()));
                let ui: Rc<dyn FeatureUi> = crate::DictationFeature::default().ui();
                let tell = told.clone();
                let done = Box::new(move |ok, _: &mut App| tell.set(Some(ok)));
                ui.run_action(Command::new(TOGGLE, json!({})), from, done, cx);
                assert_eq!(cx.global::<Seen>().1, closed, "{from:?}");
                if closed > 0 {
                    assert!(cx.global::<Seen>().0.is_empty(), "still closing");
                }
                model
            });
            cx.executor().advance_clock(Duration::from_secs(5));
            cx.run_until_parked();
            cx.read(|cx| {
                assert_eq!(cx.global::<Seen>().0, [TOGGLE], "once, {from:?}");
                assert_eq!(told.get(), Some(accepted));
                assert_eq!(model.read(cx).refusal.is_some(), !accepted);
            });
        }
    }

    #[gpui::test]
    fn a_double_click_stops_a_dictation_or_opens_the_setup_once(cx: &mut TestAppContext) {
        install(rig("ui-quick-row"), cx);
        let shown = Rc::new(Cell::new(0));
        let model = cx.update(|cx| {
            cx.set_global(Seen::default());
            cx.set_global(Host {
                dispatch: |command, cx| {
                    cx.global_mut::<Seen>().0.push(command.name);
                    true
                },
                ..quiet_host()
            });
            let model = DictationModel::new(Default::default(), cx);
            cx.set_global(DictationUi(model.clone()));
            model
        });
        let show_section: ShowSection = Rc::new({
            let shown = shown.clone();
            move |id, _, _| {
                assert_eq!(id, ID);
                shown.set(shown.get() + 1);
                true
            }
        });
        let (_, cx) =
            cx.add_window_view(|_, cx| QuickDictate::new(model.clone(), show_section, cx));
        for (phase, button) in [
            (Phase::Recording, QuickButton::Stop),
            (Phase::Idle, QuickButton::Setup),
        ] {
            cx.update(|_, cx| {
                model.update(cx, |model, _| model.phase = phase);
                assert_eq!(quick_button(phase, &steps(cx)), button);
            });
            for (click_count, acts) in [(2, false), (3, false), (1, true), (2, false), (3, false)] {
                click_at(middle("quick-dictation", cx), click_count, cx);
                cx.run_until_parked();
                let toggled = cx.update(|_, cx| std::mem::take(&mut cx.global_mut::<Seen>().0));
                let did = (toggled.len(), shown.take());
                let expected = match (acts, button) {
                    (false, _) => (0, 0),
                    (true, QuickButton::Setup) => (0, 1),
                    (true, _) => (1, 0),
                };
                assert_eq!(did, expected, "{button:?}: click {click_count}");
            }
        }
    }

    #[test]
    fn the_action_is_there_only_while_a_click_starts_or_stops_a_dictation() {
        let commands = crate::DictationFeature::default().commands();
        for (button, title) in [
            (QuickButton::Dictate, "Dictate"),
            (QuickButton::Stop, "Stop dictation"),
        ] {
            let action = action(button).unwrap();
            assert_eq!(action.id, "dictation.toggle");
            assert_eq!(action.title, title);
            check_actions(&[action], &commands);
        }
        assert_eq!(action(QuickButton::Setup), None);
        assert_eq!(action(QuickButton::Transcribing), None);
    }
}
