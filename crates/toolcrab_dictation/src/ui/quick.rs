//! The dictation's quick-strip button: starts and stops a dictation the way the section's button
//! does in a panel, and while the setup is not finished carries a warning dot and opens the
//! section, where the steps are.

use gpui::prelude::*;
use gpui::{App, Context, Entity, Subscription, Window, div, px};
use gpui_component::{ActiveTheme, Disableable};
use toolcrab_ui::{Lucide, QuickItem, QuickShape, ShowSection, host, tokens};

use super::DictationModel;
use super::logic::{QuickButton, quick_button, quick_tooltip};
use super::panel;
use super::section::{has_hotkeys, steps, toggle_from_panel};
use crate::ID;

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
        let icon = if button == QuickButton::Stop {
            Lucide::Square
        } else {
            Lucide::MicAudioLines
        };
        let toggle = toolcrab_ui::quick_toggle(
            "quick-dictation",
            icon,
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
                toggle_from_panel(model.clone(), host::close_panels, cx);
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
