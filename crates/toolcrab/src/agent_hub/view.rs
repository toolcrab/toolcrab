//! The Agents tab's view in the popover, the main window and (compact: no calls) the island. It
//! draws [`page::page`] and redraws when the agents or the agent log change.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClipboardItem, Context, Entity, FontWeight, Hsla, SharedString, Subscription,
    Window, div, px, relative,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Disableable, Icon, Sizable, h_flex, v_flex};
use toolcrab_ui::clicks::OnFirstClick;
use toolcrab_ui::scroll::ChainScroll as _;
use toolcrab_ui::{Lucide, Presentation, t, tokens};

use super::live::{self, ClaudeLink};
use super::page::{self, Card, Entry};
use super::usage::{self, Bar, Level, Show, Usage};
use crate::agents::AgentId;
use crate::main_window;
use crate::settings_window::agent_rows::Action;
use crate::settings_window::agents_page::{action_label, copy_block, row_button};
use crate::settings_window::{AgentsModel, SettingsPage};

pub(super) struct AgentHubView {
    model: Entity<AgentsModel>,
    /// The Claude Code bridge: installed or not, Install and Remove.
    link: Entity<ClaudeLink>,
    /// The island's layout.
    compact: bool,
    /// "Show more" is open; shared with the section's height.
    more_open: Rc<Cell<bool>>,
    /// When it was last drawn: a surface draws only its shown tab.
    drawn_at: Option<Instant>,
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
        let link = live::link(cx);
        let status = live::live(cx);
        let subscriptions = vec![
            cx.observe(&model, |_, _, cx| cx.notify()),
            cx.observe(&link, |_, _, cx| cx.notify()),
            cx.observe(&status, |_, _, cx| cx.notify()),
            crate::agent_log::observe(cx),
        ];
        Self {
            model,
            link,
            compact: presentation == Presentation::Island,
            more_open,
            drawn_at: None,
            _subscriptions: subscriptions,
        }
    }

    /// Reads Claude Code's settings again when the tab is shown: drawn first, or again after a
    /// while undrawn (another tab, a closed island or popover, a hidden window), and installs the
    /// usage bridge by itself when [`usage::auto_install`] says so. A tab not shown is not drawn,
    /// so it does neither.
    fn on_draw(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        let shown = self
            .drawn_at
            .is_none_or(|at| now.duration_since(at) >= SHOWN_AFTER);
        self.drawn_at = Some(now);
        let link = self.link.clone();
        if shown {
            cx.defer(move |cx| link.update(cx, |link, cx| link.refresh(cx)));
            return;
        }
        let connected = self
            .model
            .read(cx)
            .agents()
            .iter()
            .any(|state| state.id == AgentId::ClaudeCode && page::linked(state));
        let state = link.read(cx);
        if usage::auto_install(
            super::usage_choice(cx),
            connected,
            state.found.as_ref(),
            state.working,
            state.error.is_some(),
        ) {
            cx.defer(move |cx| link.update(cx, |link, cx| link.run(true, cx)));
        }
    }

    /// An agent: its icon, name and status with its buttons at the edge, then its notes below
    /// at the full width, so a narrow window wraps them by words.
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
                .when_some(entry.status.clone(), |this, status| {
                    this.child(small(status, muted, true))
                })
        } else {
            h_flex().child(name)
        };
        let details = v_flex()
            .flex_1()
            .min_w_0()
            .child(head)
            .when_some(entry.status.clone().filter(|_| !compact), |this, status| {
                this.child(small(status, muted, false))
            });
        let notes: Vec<_> = entry
            .chatgpt
            .clone()
            .map(|text| small(text, muted, false))
            .into_iter()
            .chain(
                entry
                    .note
                    .clone()
                    .map(|note| small(note, note_color, false)),
            )
            .collect();
        v_flex()
            .w_full()
            .child(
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
                    .children(
                        entry.disconnect.map(|enabled| {
                            self.button(entry, Action::Disconnect, enabled).flex_none()
                        }),
                    )
                    .children(
                        entry.button.map(|(action, enabled)| {
                            self.button(entry, action, enabled).flex_none()
                        }),
                    ),
            )
            .when(!notes.is_empty(), |this| {
                this.child(
                    v_flex()
                        .w_full()
                        .min_w_0()
                        .pl(px(NOTE_INDENT))
                        .children(notes),
                )
            })
            .into_any_element()
    }

    /// The button for `action` on `entry`, busy while it runs.
    fn button(&self, entry: &Entry, action: Action, enabled: bool) -> Button {
        let (model, index) = (self.model.clone(), entry.index);
        action_button(index, action, move |cx| {
            model.update(cx, |model, cx| model.run(index, action, cx));
        })
        .loading(entry.working == Some(action))
        .disabled(!enabled)
    }

    /// A connected agent: its row, whether it may read the clipboard history, its newest calls,
    /// Claude Code's usage block and "Try asking"; in the island without the clipboard line and the
    /// calls.
    fn card(&self, card: &Card, cx: &App) -> AnyElement {
        if self.compact {
            return v_flex()
                .w_full()
                .child(self.entry_row(&card.entry, cx))
                .when_some(card.usage.as_ref(), |this, usage| {
                    this.child(self.usage_block(usage, cx))
                })
                .child(try_block(card, cx))
                .into_any_element();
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
            .when_some(card.usage.as_ref(), |this, usage| {
                this.child(self.usage_block(usage, cx))
            })
            .child(try_block(card, cx))
            .into_any_element()
    }

    /// Claude Code's usage and sessions: the offer to install the bridge, the wait for its
    /// first report, or the bars and sessions; Remove at the end once installed.
    fn usage_block(&self, usage: &Usage, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let link = self.link.clone();
        let remove = {
            let link = link.clone();
            remove_button(usage.busy, move |cx| {
                link.update(cx, |link, cx| link.run(false, cx));
            })
        };
        let block = v_flex().w_full().gap_1().pt_2();
        let block = match &usage.show {
            Show::Offer {
                update,
                by_row,
                keeps_own,
                preview,
            } => {
                let open = preview.is_some();
                let toggle = link.clone();
                let install = link.clone();
                let button = install_button(*update, usage.busy, move |cx| {
                    install.update(cx, |link, cx| link.run(true, cx));
                });
                let preview_button = preview_button(open, move |cx| {
                    toggle.update(cx, |link, cx| {
                        link.preview_open = !link.preview_open;
                        cx.notify();
                    });
                });
                block
                    .child(with_controls(
                        small(t!("agent_hub.claude.offer"), muted, false),
                        [preview_button.into_any_element()]
                            .into_iter()
                            .chain((!*by_row).then(|| button.into_any_element())),
                    ))
                    .when(*keeps_own, |this| {
                        this.child(small(t!("agent_hub.claude.keeps_own"), muted, false))
                    })
                    .when_some(preview.clone(), |this, text| {
                        this.child(small(t!("agent_hub.claude.preview_place"), muted, false))
                            .child(copy_block(
                                "agent-hub-claude-copy".into(),
                                SharedString::from(text),
                                cx,
                            ))
                    })
            }
            Show::Waiting => block.child(with_controls(
                small(t!("agent_hub.claude.waiting"), muted, false),
                [remove.into_any_element()],
            )),
            Show::Live { bars, sessions, .. } => block
                .children(bars.iter().map(|bar| usage_bar(bar, cx)))
                .children(sessions.iter().map(|line| small(line.clone(), muted, true)))
                .child(h_flex().w_full().justify_end().child(remove)),
        };
        block
            .when_some(usage.error.clone(), |this, error| {
                this.child(small(error, theme.danger, false))
            })
            .into_any_element()
    }
}

/// The button for `action` on agent `index`, which `run` does.
fn action_button(index: usize, action: Action, run: impl Fn(&mut App) + 'static) -> Button {
    let id = format!("agent-hub-{action:?}-{index}");
    let button = row_button(id, action_label(action), run);
    match action {
        Action::Update => button.warning(),
        Action::Connect => button.primary(),
        Action::Disconnect => button,
    }
}

/// Install of the usage bridge, or Update when `update`; `busy` while an operation runs.
fn install_button(update: bool, busy: bool, run: impl Fn(&mut App) + 'static) -> Button {
    let label = if update {
        action_label(Action::Update)
    } else {
        t!("agent_hub.claude.install")
    };
    let button = row_button("agent-hub-claude-install", label, run)
        .loading(busy)
        .disabled(busy);
    if update {
        button.warning()
    } else {
        button.primary()
    }
}

/// Remove of the usage bridge; `busy` while an operation runs.
fn remove_button(busy: bool, run: impl Fn(&mut App) + 'static) -> Button {
    row_button(
        "agent-hub-claude-remove",
        t!("agent_hub.claude.remove"),
        run,
    )
    .ghost()
    .loading(busy)
    .disabled(busy)
}

/// "Show what will change" of the usage bridge, `open` or closed; `toggle` changes that.
fn preview_button(open: bool, toggle: impl Fn(&mut App) + 'static) -> Button {
    let label = t!("settings.agents.connect.show");
    fold_button("agent-hub-claude-preview", label, open, toggle)
}

/// "Show more", or "Show less" when `open`; `toggle` changes that.
fn more_button(open: bool, toggle: impl Fn(&mut App) + 'static) -> Button {
    let label = if open {
        t!("agent_hub.show_less")
    } else {
        t!("agent_hub.show_more")
    };
    fold_button("agent-hub-more", label, open, toggle)
}

/// A button with the arrow of a part that is `open` or closed; `toggle` changes that.
fn fold_button(
    id: &'static str,
    label: String,
    open: bool,
    toggle: impl Fn(&mut App) + 'static,
) -> Button {
    Button::new(id)
        .label(label)
        .icon(Icon::from(if open {
            Lucide::ChevronUp
        } else {
            Lucide::ChevronDown
        }))
        .ghost()
        .small()
        .debug_selector(move || id.into())
        .on_first_click(move |_, _, cx| toggle(cx))
}

/// "Try asking": a header that opens and closes the block on every card, and when open
/// example requests and the tour line, each copied by a click.
fn try_block(card: &Card, cx: &App) -> AnyElement {
    if card.examples.is_empty() {
        return div().into_any_element();
    }
    let theme = cx.theme();
    let (muted, hover) = (theme.muted_foreground, theme.list_hover);
    let line = || {
        h_flex()
            .h(px(page::SMALL_LINE))
            .min_w_0()
            .items_center()
            .text_size(px(tokens::TEXT_SMALL))
            .text_color(muted)
    };
    let index = card.entry.index;
    let open = card.try_open;
    let header = line()
        .id(SharedString::from(format!("agent-hub-try-{index}")))
        .gap_1()
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .debug_selector(move || format!("agent-hub-try-{index}"))
        .on_first_click(move |_, _, cx| super::set_try_open(!open, cx))
        .child(
            Icon::from(if open {
                Lucide::ChevronUp
            } else {
                Lucide::ChevronDown
            })
            .xsmall(),
        )
        .child(t!("agent_hub.try.title"));
    let row = |suffix: String, shown: String, copied: String| {
        let id = format!("agent-hub-try-{index}-{suffix}");
        line()
            .id(SharedString::from(id.clone()))
            .debug_selector(move || id)
            .gap_1()
            .cursor_pointer()
            .hover(move |style| style.bg(hover))
            .tooltip(|window, cx| {
                Tooltip::new(toolcrab_ui::tooltip::text(t!("settings.agents.copy")))
                    .build(window, cx)
            })
            .on_first_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
            })
            .child(
                Icon::from(Lucide::Copy)
                    .xsmall()
                    .text_color(muted)
                    .flex_none(),
            )
            .child(div().truncate().child(shown))
    };
    let examples = card
        .examples
        .iter()
        .enumerate()
        .map(|(n, text)| row(n.to_string(), text.clone(), text.clone()));
    v_flex()
        .w_full()
        .pt(px(4.0))
        .pb(px(4.0))
        .child(header)
        .when(open, |this| this.children(examples))
        .when(open, |this| {
            this.children(
                card.tour
                    .clone()
                    .map(|text| row("tour".into(), text, page::TOUR_COMMAND.into())),
            )
        })
        .into_any_element()
}

/// One usage window: its name, percent and reset above a slim bar in the level's colour.
fn usage_bar(bar: &Bar, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let color = match bar.level {
        Level::Normal => theme.primary,
        Level::Warning => theme.warning,
        Level::Danger => theme.danger,
    };
    let percent = t!("format.percent", value = bar.percent);
    let value = match &bar.resets {
        Some(resets) => format!("{percent} · {resets}"),
        None => percent,
    };
    v_flex()
        .w_full()
        .gap(px(4.0))
        .child(
            h_flex()
                .w_full()
                .gap_2()
                .justify_between()
                .text_size(px(tokens::TEXT_SMALL))
                .child(div().flex_none().child(bar.label.clone()))
                .child(small(value, theme.muted_foreground, true)),
        )
        .child(
            div()
                .w_full()
                .h(px(6.0))
                .rounded(px(3.0))
                .bg(theme.muted)
                .child(
                    div()
                        .h_full()
                        .rounded(px(3.0))
                        .bg(color)
                        .w(relative(f32::from(bar.percent) / 100.0)),
                ),
        )
        .into_any_element()
}

/// A gap in drawing this long counts as the tab having been out of sight.
const SHOWN_AFTER: Duration = Duration::from_secs(2);

/// Where an agent's notes start: below its name, past the icon.
const NOTE_INDENT: f32 = 24.0;

/// `text` at the full width, wrapping by words, over its `controls` at the end; the controls
/// wrap to another line where the width is short (the island, the popover), so none is cut.
fn with_controls(text: gpui::Div, controls: impl IntoIterator<Item = AnyElement>) -> gpui::Div {
    v_flex().w_full().gap_1().child(text.w_full()).child(
        h_flex()
            .w_full()
            .flex_wrap()
            .justify_end()
            .gap_2()
            .children(controls),
    )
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
    with_controls(
        div().min_w_0().child(t!("agent_hub.waiting")),
        [Button::new("agent-hub-answer")
            .label(t!("agent_hub.answer"))
            .small()
            .warning()
            .on_first_click(|_, _, cx| main_window::show_settings(SettingsPage::AGENTS, cx))
            .into_any_element()],
    )
    .into_any_element()
}

impl Render for AgentHubView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.on_draw(cx);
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
            let view = cx.entity();
            more_button(open, move |cx| {
                view.update(cx, |this, cx| {
                    this.more_open.set(!this.more_open.get());
                    cx.notify();
                });
            })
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
                        .on_first_click(|_, _, cx| main_window::show_tool(super::ID, cx)),
                )
                .child(
                    Button::new("agent-hub-settings")
                        .label(t!("agent_hub.settings"))
                        .ghost()
                        .small()
                        .on_first_click(|_, _, cx| {
                            main_window::show_settings(SettingsPage::AGENTS, cx);
                        }),
                )
        });
        v_flex()
            .id("agent-hub")
            .size_full()
            .overflow_y_chained()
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

#[cfg(test)]
mod tests;
