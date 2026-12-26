//! The microphone button of the search field and the line under the field: what the microphone
//! does, why a phrase gave no text, or that the speech model has to be downloaded and how far that
//! is, with its button at the right end.

use gpui::prelude::*;
use gpui::{ClickEvent, Context, FontWeight, Role, SharedString, Window, div, px};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::spinner::Spinner;
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Icon, Sizable, h_flex};
use toolcrab_ui::phrase::{Line, Mic, SetupButton};
use toolcrab_ui::{Lucide, labelled_icon_button, tokens};

use super::logic::{self, PhraseSize};
use super::{CHIP_OUTLINE, CHIP_PADDING, LauncherSection, MIC_SIZE};

/// The mark in the corner of the microphone that says something is to be downloaded.
const MARK_SIZE: f32 = 13.0;

impl LauncherSection {
    /// The line under the field; `None` while it does not show.
    pub(super) fn phrase_line(&self, cx: &gpui::App) -> Option<Line> {
        let mic = self.phrase.mic(cx);
        let setup = match mic {
            Mic::Listening | Mic::Decoding => None,
            _ => self.phrase.line(cx),
        };
        setup.or_else(|| logic::phrase_line(mic, self.phrase_reason.as_deref()))
    }

    /// Follows the speech model and measures the line at the section's width. Holds the tiles when
    /// it moves them without the user's doing.
    pub(super) fn measure_phrase(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        let redraw = move |cx: &mut gpui::App| {
            let _ = this.update(cx, |_, cx| cx.notify());
        };
        self.phrase.follow(redraw, cx);
        let is_by_user = std::mem::take(&mut self.phrase_asked);
        let size = self
            .phrase_line(cx)
            .map_or_else(PhraseSize::default, |line| {
                let button = line.button.map(|button| button_width(button, window, cx));
                let room = button.map_or(0.0, |width| width + tokens::GAP);
                let width = self.width.get() - room;
                let text_size = px(tokens::TEXT_BODY);
                let lines = toolcrab_ui::wrapped_lines(&line.text, text_size, width, window);
                PhraseSize::new(lines, line.button.is_some())
            });
        if size != self.phrase_size {
            self.phrase_size = size;
            if !is_by_user && !self.tiles.is_empty() {
                self.guard.hold_every(cx.background_executor().now());
            }
            // For the island, which read this section's height before.
            window.request_animation_frame();
        }
    }

    /// When the line's button went while it had the keyboard, the field gets it: else no key would
    /// reach the section. An Enter meant for the button opens no tile.
    pub(super) fn follow_phrase_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.phrase_size.has_button && self.phrase_focus.is_focused(window) {
            self.guard.hold_every(cx.background_executor().now());
            self.focus_field(window, cx);
        }
    }

    /// The microphone button at the right end of the search field.
    pub(super) fn render_mic(
        &self,
        mic: Mic,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let (icon, label) = logic::mic_button(mic)?;
        let button = labelled_icon_button("launcher-mic", icon, label.clone())
            .debug_selector(|| "launcher-mic".into())
            .small()
            .size(px(MIC_SIZE))
            .tooltip(toolcrab_ui::tooltip::text(label))
            .tab_stop(true)
            .loading(mic == Mic::Decoding)
            // Not `loading`: such a button takes no click.
            .when(mic == Mic::SettingUp, |button| button.icon(Spinner::new()))
            .when(mic == Mic::Listening, |button| button.danger())
            .on_click(cx.listener(|this, _, window, cx| this.click_mic(window, cx)));
        let mark = (mic == Mic::NeedsSetup).then(|| {
            let theme = cx.theme();
            div()
                .debug_selector(|| "launcher-mic-mark".into())
                .absolute()
                .right_0()
                .bottom_0()
                .size(px(MARK_SIZE))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(theme.primary)
                .text_color(theme.primary_foreground)
                .child(Icon::from(Lucide::ArrowDown).size(px(MARK_SIZE - 3.0)))
        });
        let button = Self::keeping_keyboard(button, cx);
        Some(button.relative().children(mark))
    }

    /// The line under the field. The words about the speech model show whole; others are cut to
    /// `PHRASE_LINES` lines, and the tooltip has all of them.
    pub(super) fn render_phrase_line(
        &self,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let line = self.phrase_line(cx)?;
        let theme = cx.theme();
        let color = match line.is_failure {
            true => theme.danger,
            false => theme.foreground,
        };
        let text = SharedString::from(line.text);
        let full = match line.detail {
            Some(detail) => format!("{text}\n{detail}").into(),
            None => text.clone(),
        };
        let PhraseSize { lines, .. } = self.phrase_size;
        let button = line
            .button
            .map(|button| self.setup_button(button, window, cx));
        Some(
            h_flex()
                .flex_none()
                .w_full()
                .h(px(logic::phrase_height(self.phrase_size)))
                .gap(px(tokens::GAP))
                .child(
                    div()
                        .debug_selector(|| "launcher-phrase-line".into())
                        .id("launcher-phrase-line")
                        .role(Role::Status)
                        .aria_label(text.clone())
                        .flex_1()
                        .min_w_0()
                        .h(px(lines as f32 * logic::PHRASE_LINE_HEIGHT))
                        .line_height(px(logic::PHRASE_LINE_HEIGHT))
                        .text_size(px(tokens::TEXT_BODY))
                        .text_color(color)
                        .overflow_hidden()
                        .line_clamp(lines)
                        .text_ellipsis()
                        .child(text)
                        .tooltip(move |window, cx| {
                            Tooltip::new(toolcrab_ui::tooltip::text(&full)).build(window, cx)
                        }),
                )
                .children(button),
        )
    }

    fn setup_button(&self, button: SetupButton, window: &Window, cx: &Context<Self>) -> Button {
        let width = button_width(button, window, cx);
        let on_click = cx.listener(move |this, event: &ClickEvent, _, cx| {
            this.phrase_asked = true;
            button.click(event, cx);
        });
        let drawn = Button::new("launcher-phrase-button")
            .debug_selector(|| "launcher-phrase-button".into())
            .label(button.label())
            .large()
            .h(px(logic::PHRASE_BUTTON_HEIGHT))
            .w(px(width))
            .px(px(CHIP_PADDING))
            .tab_stop(true)
            .track_focus(&self.phrase_focus)
            .on_click(on_click);
        match button {
            SetupButton::Download | SetupButton::Retry => drawn.primary(),
            SetupButton::Cancel => drawn.outline(),
        }
    }
}

/// The width of `button` with its whole label, as `Root` draws it.
fn button_width(button: SetupButton, window: &Window, cx: &gpui::App) -> f32 {
    let theme = cx.theme();
    let mut font = gpui::font(theme.font_family.clone());
    font.weight = FontWeight::NORMAL;
    let label = toolcrab_ui::line_width(&button.label(), font, theme.font_size, window);
    label + 2.0 * (CHIP_PADDING + CHIP_OUTLINE)
}
