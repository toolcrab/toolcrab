//! The sentence that says why something failed, as a section or a row shows it: the icon of its
//! tone and the whole text, wrapped. [`failure_line`] draws it, [`failure_height`] is its height.

use gpui::prelude::*;
use gpui::{
    App, Bounds, Div, Pixels, Role, SharedString, Stateful, Window, WindowTextSystem, canvas, div,
    px,
};
use gpui_component::{ActiveTheme, Icon, h_flex};

use crate::attention::{self, Tone};
use crate::scroll::ask_to_reveal;
use crate::{tokens, wrapped_lines_in};

/// The text size of every failure sentence.
pub const FAILURE_TEXT: f32 = tokens::TEXT_SMALL;
/// The height of one line of the sentence, also the side of its icon.
pub const FAILURE_LINE_HEIGHT: f32 = 16.0;
/// Between the icon and the sentence.
const ICON_GAP: f32 = 4.0;

/// The height of [`failure_line`] with `text` when it is `width` points wide.
pub fn failure_height(text: &str, width: f32, cx: &App) -> f32 {
    let font = gpui::font(cx.theme().font_family.clone());
    let text_system = WindowTextSystem::new(cx.text_system().clone());
    let room = width - FAILURE_LINE_HEIGHT - ICON_GAP;
    let lines = match wrapped_lines_in(text, font, px(FAILURE_TEXT), room, &text_system) {
        usize::MAX => 1,
        lines => lines.max(1),
    };
    lines as f32 * FAILURE_LINE_HEIGHT
}

/// `text` whole, wrapped to the width its parent gives, beside the icon of `tone`. A screen reader
/// gets it as a status. In a horizontal row the caller adds `.flex_1().min_w_0()`. Tests find the
/// line by `id` and its text by `<id>-text`.
///
/// When it appears or its text changes in a [`crate::scroll::ChainedScroll`] or a row of
/// [`crate::scroll::RevealingRows`] that was drawn in the frame before, that area or list brings it
/// into view, once; a line drawn first together with its area or row moves nothing. Of several
/// such lines in one area or list the first one is brought into view. Lines under one parent need
/// different ids.
///
/// Decision record: `docs/adr/0140-failures-say-why-in-the-apps-language.md`.
pub fn failure_line(
    id: &'static str,
    tone: Tone,
    text: impl Into<SharedString>,
    cx: &App,
) -> Stateful<Div> {
    let theme = cx.theme();
    let text = text.into();
    let said = text.clone();
    let asker = canvas(
        move |bounds, window, _| ask_when_new(said, bounds, window),
        |_, _, _, _| {},
    );
    h_flex()
        .relative()
        .id(id)
        .debug_selector(|| id.into())
        .role(Role::Status)
        .aria_label(text.clone())
        .flex_none()
        .gap(px(ICON_GAP))
        .items_start()
        .font_family(theme.font_family.clone())
        .text_size(px(FAILURE_TEXT))
        .line_height(px(FAILURE_LINE_HEIGHT))
        .text_color(theme.foreground)
        .child(
            Icon::from(attention::icon(tone))
                .size(px(FAILURE_LINE_HEIGHT))
                .flex_none()
                .text_color(attention::colour(tone, cx)),
        )
        .child(
            div()
                .debug_selector(|| format!("{id}-text"))
                .flex_1()
                .min_w_0()
                .child(text),
        )
        .child(asker.absolute().inset_0())
}

/// The sentence a line showed when it was last drawn.
struct Said(SharedString);

/// Asks the scroll area around the line at `bounds` to show it when `text` is not what the line
/// said in the frame before.
fn ask_when_new(text: SharedString, bounds: Bounds<Pixels>, window: &mut Window) {
    let new = window.with_global_id("said".into(), |id, window| {
        window.with_element_state(id, |before: Option<Said>, _| {
            let new = before.is_none_or(|before| before.0 != text);
            (new, Said(text))
        })
    });
    if new {
        ask_to_reveal(bounds);
    }
}

#[cfg(test)]
mod row_tests;
#[cfg(test)]
mod scroll_tests;

#[cfg(test)]
mod tests {
    use gpui::{Context, TestAppContext};

    use super::*;

    const SHORT: &str = "The disk is full.";
    const LONG: &str = "Toolcrab is not allowed to stop this process. It belongs to another user \
                        or to the system, or it runs with higher rights.";

    struct Line(&'static str, f32);

    impl Render for Line {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let line = failure_line("failure", Tone::Error, self.0, cx);
            div().flex().flex_col().w(px(self.1)).child(line)
        }
    }

    #[gpui::test]
    fn a_failure_is_drawn_whole_and_as_tall_as_measured(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        for (text, width, least, most) in [
            (SHORT, 276.0, 1, 1),
            (LONG, 276.0, 2, 9),
            (LONG, 140.0, 4, 30),
            (LONG, 2_000.0, 1, 1),
            ("", 276.0, 1, 1),
        ] {
            let (_, cx) = cx.add_window_view(|_, _| Line(text, width));
            cx.run_until_parked();
            let line = cx.debug_bounds("failure").unwrap();
            let words = cx.debug_bounds("failure-text").unwrap();
            let measured = cx.update(|_, cx| failure_height(text, width, cx));
            let at = format!("{text:?} at {width}");
            assert_eq!(f32::from(line.size.height), measured, "{at}");
            if !text.is_empty() {
                assert_eq!(words.size.height, line.size.height, "{at}");
            }
            assert!(words.right() <= px(width), "{at}: {words:?}");
            let lines = (measured / FAILURE_LINE_HEIGHT) as usize;
            assert!((least..=most).contains(&lines), "{at}: {lines} lines");
        }
    }
}
