//! The second half of the window, after a click on **Remove**: [`Progress`] is the way to it from
//! the watcher's thread, [`Shown`] is what it shows.

use std::convert::Infallible;
use std::sync::mpsc::Receiver;

use futures::channel::mpsc;
use gpui::prelude::*;
use gpui::{App, Div, Role, ScrollHandle, SharedString, Stateful, div, px};
use gpui_component::{h_flex, v_flex};
use toolcrab_ui::attention::Tone;
use toolcrab_ui::clicks::OnFirstClick;
use toolcrab_ui::failure_line::{FAILURE_LINE_HEIGHT, failure_line};
use toolcrab_ui::i18n;
use toolcrab_ui::scroll::ChainScroll;

use super::{BODY_LINE, BODY_TEXT, GAP, PADDING, large_button};
use crate::removal_watcher::clean_up::{Became, Line};
use crate::removal_watcher::result_text::{self, End};

/// What the watcher's thread tells the window.
pub(super) enum News {
    Started,
    Line(Line),
    Ended {
        failed: bool,
    },
    /// No clean-up comes, although the answer was Remove.
    NothingRemoved,
}

/// The window while the clean-up runs. It cannot be closed by the person until [`Progress::finish`].
/// Dropping it closes the window.
pub struct Progress {
    news: mpsc::UnboundedSender<News>,
    /// Ends when the window is gone.
    closed: Receiver<Infallible>,
}

impl Progress {
    pub(super) fn start(news: mpsc::UnboundedSender<News>, closed: Receiver<Infallible>) -> Self {
        let progress = Self { news, closed };
        progress.tell(News::Started);
        progress
    }

    /// Adds `line` to the list. Does not block.
    pub fn add(&self, line: Line) {
        self.tell(News::Line(line));
    }

    /// Shows how the clean-up ended, `failed` when it gave an error, and returns once the person
    /// has closed the window; at once when there is no window any more.
    pub fn finish(self, failed: bool) {
        self.tell(News::Ended { failed });
        let _ = self.closed.recv();
    }

    /// The clean-up goes on without a window, so a window that is gone is no error.
    fn tell(&self, news: News) {
        let _ = self.news.unbounded_send(news);
    }
}

/// The clean-up as the window shows it.
#[derive(Default)]
pub(super) struct Shown {
    lines: Vec<Line>,
    end: Option<End>,
    scroll: ScrollHandle,
}

impl Shown {
    pub(super) fn nothing_removed() -> Self {
        Self {
            end: Some(End::NotConfirmed),
            ..Self::default()
        }
    }

    /// Adds `line`, and scrolls to it.
    pub(super) fn add(&mut self, line: Line) {
        self.lines.push(line);
        self.scroll.scroll_to_bottom();
    }

    /// Shows the result from its top, with what is left before all else.
    pub(super) fn finish(&mut self, failed: bool) {
        self.end = Some(End::of(&self.lines, failed));
        self.lines.sort_by_key(|line| !result_text::is_left(line));
        self.scroll = ScrollHandle::new();
    }

    pub(super) fn has_ended(&self) -> bool {
        self.end.is_some()
    }

    pub(super) fn content(&self, cx: &App) -> Stateful<Div> {
        let locale = i18n::locale();
        let headline: SharedString = match self.end {
            None => result_text::in_progress(&locale),
            Some(end) => end.text(&locale),
        }
        .into();
        let lines = (0..)
            .zip(&self.lines)
            .map(|(number, line)| row(number, line, &locale, cx));
        v_flex()
            .id("removal-result")
            .role(Role::Dialog)
            .aria_label(headline.clone())
            .child(
                div()
                    .id("removal-result-headline")
                    .role(Role::Status)
                    .aria_label(headline.clone())
                    .min_h_0()
                    .mr(px(-PADDING))
                    .pr(px(PADDING))
                    .child(
                        div()
                            .debug_selector(|| HEADLINE.into())
                            .flex_none()
                            .child(headline),
                    )
                    .overflow_y_chained()
                    .scrollbar(),
            )
            .child(
                v_flex()
                    .id("removal-result-lines")
                    .debug_selector(|| LINES.into())
                    .flex_1()
                    .min_h_0()
                    .mr(px(-PADDING))
                    .pr(px(PADDING))
                    .gap(px(GAP))
                    .children(lines)
                    .overflow_y_chained()
                    .track_scroll(&self.scroll)
                    .scrollbar(),
            )
            .children(self.end.map(|_| {
                let close = large_button(CLOSE, result_text::close(&locale).into())
                    .on_first_click(|_, window, _| window.remove_window());
                h_flex().flex_none().justify_end().child(close)
            }))
    }
}

pub(super) const HEADLINE: &str = "removal-result-headline-text";
pub(super) const LINES: &str = "removal-result-lines";
pub(super) const CLOSE: &str = "removal-result-close";

/// The line at the place `number`, whole. What is left has the icon of a failure or a warning.
fn row(number: usize, line: &Line, locale: &str, cx: &App) -> Stateful<Div> {
    let text: SharedString = result_text::line_text(locale, line).into();
    let row = div()
        .id(("removal-result-line", number))
        .debug_selector(|| format!("removal-result-line-{number}"))
        .flex_none();
    if !result_text::is_left(line) {
        return row
            .role(Role::Paragraph)
            .aria_label(text.clone())
            .pl(px(MARK_WIDTH))
            .child(text);
    }
    let tone = match line.became {
        Became::Failed { .. } => Tone::Error,
        _ => Tone::Warning,
    };
    row.child(
        failure_line("removal-result-left", tone, text, cx)
            .text_size(px(BODY_TEXT))
            .line_height(px(BODY_LINE)),
    )
}

/// The room of the icon of a [`failure_line`], so that all texts begin at one edge.
const MARK_WIDTH: f32 = FAILURE_LINE_HEIGHT + 4.0;

#[cfg(test)]
mod tests;
