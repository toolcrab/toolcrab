//! The dictation's quick-strip button: starts and stops a dictation the way the section's button
//! does in a panel, and while the setup is not finished carries a warning dot and opens the
//! section, where the steps are.

use gpui::prelude::*;
use gpui::{App, Context, Entity, Subscription, Window, div, px};
use gpui_component::{ActiveTheme, Disableable};
use serde_json::json;
use toolcrab_core::Command;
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
        on: None,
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
        .disabled(button == QuickButton::Transcribing);
        let (model, show_section) = (self.model.clone(), self.show_section.clone());
        let toggle = toggle.on_click(move |_, window, cx| {
            if button == QuickButton::Setup {
                if !show_section(ID, window, cx) {
                    host::show_tool(ID, cx);
                }
            } else {
                toggle_from(host::QUICK_STRIP, model.clone(), cx);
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
    use toolcrab_core::Feature;
    use toolcrab_ui::testing::check_actions;

    use super::*;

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
