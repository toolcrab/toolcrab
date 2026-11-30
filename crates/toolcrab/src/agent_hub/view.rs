//! The Agents tab's view in the popover, the main window and (compact: a line per agent, no
//! calls) the island. It draws `page::page` and redraws when the agents or the agent log change.

use std::cell::Cell;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, Entity, FontWeight, Hsla, SharedString, Subscription, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{ActiveTheme, Disableable, Icon, Sizable, h_flex, v_flex};
use toolcrab_ui::{Lucide, Presentation, t, tokens};

use super::page::{Card, Entry};
use crate::main_window;
use crate::settings_window::agent_rows::Action;
use crate::settings_window::agents_page::action_label;
use crate::settings_window::{AgentsModel, SettingsPage};

pub(super) struct AgentHubView {
    model: Entity<AgentsModel>,
    /// The island's layout.
    compact: bool,
    /// "Show more" is open; shared with the section's height.
    more_open: Rc<Cell<bool>>,
    _subscriptions: Vec<Subscription>,
}

impl AgentHubView {
    pub(super) fn new(
        model: Entity<AgentsModel>,
        presentation: Presentation,
        more_open: Rc<Cell<bool>>,
        cx: &mut Context<Self>,
    ) -> Self {
        model.update(cx, |model, cx| model.start(cx));
        let subscriptions = vec![
            cx.observe(&model, |_, _, cx| cx.notify()),
            crate::agent_log::observe(cx),
        ];
        Self {
            model,
            compact: presentation == Presentation::Island,
            more_open,
            _subscriptions: subscriptions,
        }
    }

    /// An agent: its icon, name and lines, and its button at the edge.
    fn entry_row(&self, entry: &Entry, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let note_color = if entry.failed { theme.danger } else { muted };
        let compact = self.compact;
        let name = div()
            .flex_none()
            .font_weight(FontWeight::MEDIUM)
            .child(entry.name);
        let head = if compact {
            h_flex()
                .gap_2()
                .min_w_0()
                .child(name)
                .child(small(entry.status.clone(), muted, true))
        } else {
            h_flex().child(name)
        };
        let details = v_flex()
            .flex_1()
            .min_w_0()
            .child(head)
            .when(!compact, |this| {
                this.child(small(entry.status.clone(), muted, false))
            })
            .when_some(entry.chatgpt.clone(), |this, text| {
                this.child(small(text, muted, compact))
            })
            .when_some(entry.note.clone(), |this, note| {
                this.child(small(note, note_color, compact))
            });
        h_flex()
            .w_full()
            .min_h(px(tokens::ROW_HEIGHT))
            .gap_2()
            .items_center()
            .child(
                div()
                    .flex_none()
                    .text_color(muted)
                    .child(Icon::from(Lucide::Bot).small()),
            )
            .child(details)
            .children(self.button(entry))
            .into_any_element()
    }

    /// Connect or Update, busy while it runs.
    fn button(&self, entry: &Entry) -> Option<Button> {
        let (action, enabled) = entry.button?;
        let (model, index) = (self.model.clone(), entry.index);
        let button = Button::new(SharedString::from(format!("agent-hub-{action:?}-{index}")))
            .label(action_label(action))
            .small()
            .loading(entry.busy)
            .disabled(!enabled)
            .on_click(move |_, _, cx| {
                model.update(cx, |model, cx| model.run(index, action, cx));
            });
        Some(match action {
            Action::Update => button.warning(),
            Action::Connect | Action::Disconnect => button.primary(),
        })
    }

    /// A connected agent: its row, whether it may read the clipboard history and its newest
    /// calls; in the island its row only.
    fn card(&self, card: &Card, cx: &App) -> AnyElement {
        if self.compact {
            return self.entry_row(&card.entry, cx);
        }
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let calls = v_flex()
            .text_size(px(tokens::TEXT_SMALL))
            .text_color(muted)
            .when(card.calls.is_empty(), |this| {
                this.child(t!("agent_hub.no_calls"))
            })
            .when(!card.calls.is_empty(), |this| {
                this.font_family(theme.mono_font_family.clone())
            })
            .children(
                card.calls
                    .iter()
                    .map(|line| div().truncate().child(line.clone())),
            );
        v_flex()
            .w_full()
            .p(px(8.0))
            .rounded(px(tokens::RADIUS_CONTROL))
            .border_1()
            .border_color(theme.border)
            .child(self.entry_row(&card.entry, cx))
            .when_some(card.clipboard_reads.clone(), |this, text| {
                this.child(small(text, muted, false))
            })
            .child(calls)
            .into_any_element()
    }
}

/// A line of small text in `color`, cut to one line when `one_line`.
fn small(text: impl Into<SharedString>, color: Hsla, one_line: bool) -> gpui::Div {
    div()
        .min_w_0()
        .text_size(px(tokens::TEXT_SMALL))
        .text_color(color)
        .when(one_line, |this| this.truncate())
        .child(text.into())
}

/// That an agent waits for an answer, and the button to the Agents page where it is given.
fn waiting_line() -> AnyElement {
    h_flex()
        .w_full()
        .min_h(px(tokens::ROW_HEIGHT))
        .gap_2()
        .items_center()
        .child(div().flex_1().min_w_0().child(t!("agent_hub.waiting")))
        .child(
            Button::new("agent-hub-answer")
                .label(t!("agent_hub.answer"))
                .small()
                .warning()
                .on_click(|_, _, cx| main_window::show_settings(SettingsPage::AGENTS, cx)),
        )
        .into_any_element()
}

impl Render for AgentHubView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = super::current(cx);
        let compact = self.compact;
        let muted = cx.theme().muted_foreground;
        let open = self.more_open.get();
        let intro = if compact {
            t!("agent_hub.intro_short")
        } else {
            t!("agent_hub.intro")
        };
        let toggle = (!page.more.is_empty()).then(|| {
            Button::new("agent-hub-more")
                .label(if open {
                    t!("agent_hub.show_less")
                } else {
                    t!("agent_hub.show_more")
                })
                .icon(Icon::from(if open {
                    Lucide::ChevronUp
                } else {
                    Lucide::ChevronDown
                }))
                .ghost()
                .small()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.more_open.set(!this.more_open.get());
                    cx.notify();
                }))
        });
        let footer = compact.then(|| {
            h_flex()
                .justify_end()
                .gap_2()
                .child(
                    Button::new("agent-hub-window")
                        .label(t!("agent_hub.open_window"))
                        .ghost()
                        .small()
                        .on_click(|_, _, cx| main_window::show_tool(super::ID, cx)),
                )
                .child(
                    Button::new("agent-hub-settings")
                        .label(t!("agent_hub.settings"))
                        .ghost()
                        .small()
                        .on_click(|_, _, cx| main_window::show_settings(SettingsPage::AGENTS, cx)),
                )
        });
        v_flex()
            .id("agent-hub")
            .size_full()
            .overflow_y_scroll()
            .gap(px(tokens::GAP))
            .text_size(px(tokens::TEXT_BODY))
            .when(page.intro, |this| {
                this.child(small_body(intro, muted, compact))
            })
            .when(page.waiting, |this| this.child(waiting_line()))
            .when(page.checking, |this| {
                this.child(small_body(t!("agent_hub.checking"), muted, compact))
            })
            .when(page.none_installed, |this| {
                this.child(small_body(t!("agent_hub.none_installed"), muted, compact))
            })
            .children(page.cards.iter().map(|card| self.card(card, cx)))
            .children(page.rows.iter().map(|entry| self.entry_row(entry, cx)))
            .when_some(toggle, |this, toggle| this.child(h_flex().child(toggle)))
            .when(open, |this| {
                this.children(page.more.iter().map(|entry| self.entry_row(entry, cx)))
            })
            .children(footer)
    }
}

/// A line of body text in `color`, cut to one line when `one_line`.
fn small_body(text: String, color: Hsla, one_line: bool) -> gpui::Div {
    div()
        .min_w_0()
        .text_color(color)
        .when(one_line, |this| this.truncate())
        .child(text)
}
