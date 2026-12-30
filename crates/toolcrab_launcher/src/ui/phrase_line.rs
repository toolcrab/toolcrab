//! The microphone button of the search field and the line under the field: what the microphone
//! does, why a phrase gave no text, or that the speech model has to be downloaded and how far that
//! is, with its button at the right end.

use gpui::prelude::*;
use gpui::{
    Context, Div, FontWeight, KeyDownEvent, MouseButton, MouseDownEvent, Role, SharedString,
    Stateful, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::spinner::Spinner;
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Icon, Sizable, h_flex};
use toolcrab_ui::attention::Tone;
use toolcrab_ui::clicks::OnFirstClick;
use toolcrab_ui::failure_line::{failure_height, failure_line};
use toolcrab_ui::phrase::{Line, Mic, SetupButton};
use toolcrab_ui::{Lucide, labelled_icon_button, tokens};

use super::logic::{self, PhraseSize, Pressed};
use super::{CHIP_OUTLINE, CHIP_PADDING, LauncherSection, MIC_SIZE, is_press_key};

/// The text of the line under the field.
const PHRASE_LINE: &str = "launcher-phrase-line";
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
    ///
    /// Decision record: `docs/adr/0049-launcher-render-follows-state.md`.
    pub(super) fn measure_phrase(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        let redraw = move |cx: &mut gpui::App| {
            let _ = this.update(cx, |_, cx| cx.notify());
        };
        self.phrase.follow(redraw, cx);
        let is_by_user = std::mem::take(&mut self.phrase_asked);
        let line = self.phrase_line(cx);
        self.follow_phrase_button(line.as_ref().and_then(|line| line.button), cx);
        let size = line.map_or_else(PhraseSize::default, |line| {
            let label = line.button.map(SetupButton::label);
            size_of(&line, label.as_deref(), self.width.get(), window, cx)
        });
        if size != self.phrase_size {
            let is_moved = logic::phrase_height(size) != logic::phrase_height(self.phrase_size);
            self.phrase_size = size;
            if is_moved && !is_by_user && !self.tiles.is_empty() {
                self.guard.hold_every(cx.background_executor().now());
            }
            window.request_animation_frame();
        }
    }

    fn follow_phrase_button(&mut self, button: Option<SetupButton>, cx: &gpui::App) {
        let before = self.phrase_button.map(|(button, _)| button);
        if button != before {
            let since = before.map(|_| cx.background_executor().now());
            self.phrase_button = button.map(|button| (button, since));
        }
    }

    /// Around a button drawn as `on`: notes the presses that begin on it, for
    /// [`Self::is_released_on`]. One just after the line's button took the place of another was
    /// meant for that one, and a repeat of a held key begins none.
    fn noting_press(around: Div, on: Pressed, cx: &Context<Self>) -> Div {
        around
            .capture_any_mouse_down(cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                if event.button == MouseButton::Left {
                    this.press(on, cx);
                }
            }))
            .capture_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                if is_press_key(&event.keystroke) && this.key_pressed(event.is_held, cx) {
                    this.press(on, cx);
                }
            }))
    }

    fn press(&mut self, on: Pressed, cx: &gpui::App) {
        let since = match on {
            Pressed::Mic(_) => None,
            Pressed::Setup(_) => self.phrase_button.and_then(|(_, since)| since),
        };
        let now = cx.background_executor().now();
        let is_late = since.is_some_and(|at| logic::in_guard(at, now));
        self.pressed = (!is_late).then_some(on);
    }

    /// Whether the press that ends now on `on` began on it too, and it still means the same: it may
    /// have changed since it was drawn.
    fn is_released_on(&mut self, on: Pressed, cx: &gpui::App) -> bool {
        let is_same = match on {
            Pressed::Mic(mic) => self.phrase.mic(cx) == mic,
            Pressed::Setup(button) => {
                self.phrase_line(cx).and_then(|line| line.button) == Some(button)
            }
        };
        self.pressed.take() == Some(on) && is_same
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
            .on_first_click(cx.listener(move |this, _, window, cx| {
                if this.is_released_on(Pressed::Mic(mic), cx) {
                    this.click_mic(window, cx);
                }
            }));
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
        let button = Self::noting_press(button, Pressed::Mic(mic), cx);
        Some(button.relative().children(mark))
    }

    /// The line under the field. A failure and the words about the speech model show whole; others
    /// are cut to [`logic::PHRASE_LINES`] lines, and the tooltip has all of them.
    pub(super) fn render_phrase_line(
        &self,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let line = self.phrase_line(cx)?;
        let button = line
            .button
            .map(|button| self.setup_button(button, window, cx));
        let text = match line.is_failure {
            true => failure_line(PHRASE_LINE, Tone::Error, line.text, cx)
                .flex_1()
                .min_w_0(),
            false => self.phrase_text(line, cx),
        };
        Some(
            h_flex()
                .flex_none()
                .w_full()
                .h(px(logic::phrase_height(self.phrase_size)))
                .gap(px(tokens::GAP))
                .child(text)
                .children(button),
        )
    }

    /// The text of a `line` that is no failure.
    fn phrase_text(&self, line: Line, cx: &Context<Self>) -> Stateful<Div> {
        let label = SharedString::from(line.label().to_string());
        let text = SharedString::from(line.text);
        let full = text.clone();
        let height = self.phrase_size.text;
        let lines = (height / logic::PHRASE_LINE_HEIGHT).round() as usize;
        div()
            .debug_selector(|| PHRASE_LINE.into())
            .id(PHRASE_LINE)
            .role(Role::Status)
            .aria_label(label)
            .flex_1()
            .min_w_0()
            .h(px(height))
            .line_height(px(logic::PHRASE_LINE_HEIGHT))
            .text_size(px(tokens::TEXT_BODY))
            .text_color(cx.theme().foreground)
            .overflow_hidden()
            .line_clamp(lines)
            .text_ellipsis()
            .child(text)
            .tooltip(move |window, cx| {
                Tooltip::new(toolcrab_ui::tooltip::text(&full)).build(window, cx)
            })
    }

    fn setup_button(&self, button: SetupButton, window: &Window, cx: &Context<Self>) -> Div {
        let width = label_width(&button.label(), window, cx);
        let on_click = cx.listener(move |this, _, _, cx| {
            if this.is_released_on(Pressed::Setup(button), cx) {
                this.phrase_asked = true;
                button.click(cx);
            }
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
            .on_first_click(on_click);
        let drawn = match button {
            SetupButton::Download | SetupButton::Retry => drawn.primary(),
            SetupButton::Cancel => drawn.outline(),
        };
        let around = div().flex_none().child(drawn);
        Self::noting_press(around, Pressed::Setup(button), cx)
    }
}

/// The size of `line` in `width` points, with its button if that shows `label`. A text that counts
/// has the room of its widest from the start.
pub(super) fn size_of(
    line: &Line,
    label: Option<&str>,
    width: f32,
    window: &Window,
    cx: &gpui::App,
) -> PhraseSize {
    let has_button = label.is_some();
    let room = width - label.map_or(0.0, |label| label_width(label, window, cx) + tokens::GAP);
    if line.is_failure {
        let text = failure_height(&line.text, room, cx);
        return PhraseSize { text, has_button };
    }
    let text = line.widest.as_ref().unwrap_or(&line.text);
    let lines = toolcrab_ui::wrapped_lines(text, px(tokens::TEXT_BODY), room, window);
    PhraseSize::new(lines, has_button)
}

/// The width of the line's button with its whole `label`, as `Root` draws it.
fn label_width(label: &str, window: &Window, cx: &gpui::App) -> f32 {
    let theme = cx.theme();
    let mut font = gpui::font(theme.font_family.clone());
    font.weight = FontWeight::NORMAL;
    let label = toolcrab_ui::line_width(label, font, theme.font_size, window);
    label + 2.0 * (CHIP_PADDING + CHIP_OUTLINE)
}
