//! The cell "Save preset" of an equalizer row and its popover, which asks for the name of the
//! user's new preset.

use gpui::prelude::*;
use gpui::{
    Anchor, AnyElement, Context, Entity, FocusHandle, Focusable, Role, SharedString,
    StyleRefinement, Subscription, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Enter, Input, InputEvent, InputState};
use gpui_component::popover::Popover;
use gpui_component::{ActiveTheme, Disableable, Sizable, h_flex, v_flex};
use toolcrab_ui::{t, tokens, tooltip};

use super::eq_mode;
use super::logic::{EqChip, EqShown, EqTarget};
use super::{AudioModel, MixerSection, chip_cell};
use crate::AudioHandle;
use crate::commands::reserved_names;
use crate::service::{
    AudioApp, EqChoice, MAX_NAME_CHARS, MAX_PRESETS, Preset, PresetChangeError, PresetError,
    PresetSource,
};

const POPOVER_WIDTH: f32 = 260.0;

/// What the equalizer row on screen needs to save a preset.
pub(super) struct EqPresets {
    name: Entity<InputState>,
    /// The popover of "Save preset", while it is open.
    saving: Option<Saving>,
    save_button: FocusHandle,
    edit_button: FocusHandle,
    /// The popover's button "Save" or "Replace".
    confirm: FocusHandle,
    _name_events: Subscription,
}

struct Saving {
    target: EqTarget,
    note: Option<Note>,
}

/// What stands under the name field until the next typing.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Note {
    Error(String),
    /// The user's preset `id` has this name already: replace it?
    Replace {
        id: u32,
        name: String,
    },
}

impl Note {
    fn text(&self) -> String {
        match self {
            Self::Error(text) => text.clone(),
            Self::Replace { name, .. } => {
                t!("audio.equalizer.presets.replace_question", name = name)
            }
        }
    }
}

impl EqPresets {
    pub(super) fn new(window: &mut Window, cx: &mut Context<MixerSection>) -> Self {
        let name = cx.new(|cx| InputState::new(window, cx));
        Self {
            _name_events: cx.subscribe_in(&name, window, MixerSection::on_preset_name),
            name,
            saving: None,
            save_button: cx.focus_handle(),
            edit_button: cx.focus_handle(),
            confirm: cx.focus_handle(),
        }
    }
}

/// The user's preset whose curve `shown` plays, or for an own curve the one its edit started
/// from (`origin`).
fn source_preset(shown: &EqShown, origin: Option<u32>) -> Option<u32> {
    match shown.playing {
        EqChoice::Saved(saved) => Some(saved.id),
        EqChoice::Custom | EqChoice::Points if shown.own.is_some() => origin,
        _ => None,
    }
}

/// Why a preset was not saved, renamed or replaced, for the line under its name.
pub(super) fn error_text(error: &PresetChangeError) -> String {
    match error {
        PresetChangeError::Flat => t!("audio.equalizer.presets.save_flat_tooltip"),
        PresetChangeError::Refused(text) => text.clone(),
        PresetChangeError::Preset(error) => match error {
            PresetError::Empty => t!("audio.equalizer.presets.empty"),
            PresetError::TooLong => t!("audio.equalizer.presets.too_long", count = MAX_NAME_CHARS),
            PresetError::Control => t!("audio.equalizer.presets.control"),
            PresetError::Taken(_) => t!("audio.equalizer.presets.taken"),
            PresetError::Reserved => t!("audio.equalizer.presets.reserved"),
            PresetError::Full => t!("audio.equalizer.presets.full", count = MAX_PRESETS),
            PresetError::Unknown => t!("audio.equalizer.presets.gone"),
        },
    }
}

/// The name field for a screen reader; an error is read with it, as the focus stays there.
fn field_name(note: Option<&Note>) -> String {
    let name = t!("audio.equalizer.presets.name");
    match note {
        Some(Note::Error(error)) => format!("{name}. {error}"),
        _ => name,
    }
}

/// The label of the popover's main button, and its name for a screen reader, which hears the
/// question with the button that answers it.
fn confirm_names(note: Option<&Note>) -> (String, String) {
    match note {
        Some(note @ Note::Replace { .. }) => {
            let label = t!("audio.equalizer.presets.replace");
            let name = format!("{label}. {}", note.text());
            (label, name)
        }
        _ => {
            let label = t!("audio.equalizer.presets.save_button");
            (label.clone(), label)
        }
    }
}

impl AudioModel {
    /// Keeps which of the user's presets the edit of `target`'s curve that comes now starts from.
    pub(super) fn note_eq_origin(&mut self, target: &EqTarget) {
        if let Some(shown) = self.equalizer_shown(target) {
            let view = self.eq_views.entry(target.clone()).or_default();
            view.origin = source_preset(&shown, view.origin);
        }
    }
}

impl MixerSection {
    /// Closes the popover when its equalizer leaves the screen.
    pub(super) fn sync_eq_presets(&mut self, cx: &mut Context<Self>) {
        let target = self.eq_target(cx);
        self.eq_presets
            .saving
            .take_if(|saving| target.as_ref() != Some(&saving.target));
    }

    fn open_save(&mut self, target: &EqTarget, window: &mut Window, cx: &mut Context<Self>) {
        let model = self.model.read(cx);
        let Some(shown) = model.equalizer_shown(target) else {
            return;
        };
        let origin = model.eq_views.get(target).and_then(|view| view.origin);
        let name = source_preset(&shown, origin)
            .and_then(|id| model.presets.get(id))
            .map(|preset| preset.name.clone())
            .unwrap_or_default();
        self.eq_presets.saving = Some(Saving {
            target: target.clone(),
            note: None,
        });
        self.eq_presets.name.update(cx, |field, cx| {
            field.set_placeholder(t!("audio.equalizer.presets.name"), window, cx);
            field.set_value(name, window, cx);
            field.select_all(window, cx);
        });
        cx.notify();
    }

    fn close_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.eq_presets.saving = None;
        window.focus(&self.eq_presets.save_button, cx);
        cx.notify();
    }

    fn on_preset_name(
        &mut self,
        _: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::PressEnter { .. } => {
                self.key_guard.spend("enter");
                self.save_as_new(window, cx);
            }
            InputEvent::Change => {
                if let Some(saving) = &mut self.eq_presets.saving {
                    saving.note = None;
                    cx.notify();
                }
            }
            _ => {}
        }
    }

    /// The popover's button "Save" or "Replace" was pressed.
    fn confirm_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let asked = match self.eq_presets.saving.as_ref().map(|saving| &saving.note) {
            Some(Some(Note::Replace { id, .. })) => Some(*id),
            _ => None,
        };
        let typed = self.eq_presets.name.read(cx).value();
        // Agents change presets too: the question holds only for the preset it named.
        let presets = self.model.read(cx).handle.presets();
        match asked.filter(|id| presets.by_name(&typed).map(|preset| preset.id) == Some(*id)) {
            Some(id) => self.save_with(window, cx, |handle, source| {
                handle.replace_preset(id, source)
            }),
            None => self.save_as_new(window, cx),
        }
    }

    /// Saves under the typed name, or asks when one of the user's presets has it.
    fn save_as_new(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.eq_presets.name.read(cx).value();
        self.save_with(window, cx, |handle, source| {
            handle.save_preset(&typed, source, &reserved_names())
        });
    }

    /// Runs `save` for the popover's target, which plays the preset afterwards, and closes the
    /// popover; a refusal stays with its text.
    fn save_with(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        save: impl FnOnce(&AudioHandle, PresetSource) -> Result<Preset, PresetChangeError>,
    ) {
        let Some(target) = self.eq_presets.saving.as_ref().map(|s| s.target.clone()) else {
            return;
        };
        let model = self.model.read(cx);
        let app = match &target {
            EqTarget::Master => None,
            EqTarget::App(key) => match model.eq_app(key).and_then(AudioApp::key) {
                Some(id) => Some(id),
                None => return self.close_save(window, cx),
            },
        };
        let source = app
            .as_deref()
            .map_or(PresetSource::Master, PresetSource::App);
        let handle = model.handle.clone();
        let shown = model.equalizer_shown(&target);
        let note = match save(&handle, source) {
            Ok(preset) => {
                self.forget_sent_points();
                self.model.update(cx, |model, cx| {
                    if let Some(shown) = shown {
                        let chip = EqChip::Choice(preset.saved().into());
                        let view = model.eq_views.entry(target).or_default();
                        *view = eq_mode::view_after_pick(chip, &shown, *view);
                    }
                    model.refresh(cx);
                });
                return self.close_save(window, cx);
            }
            Err(PresetChangeError::Preset(PresetError::Taken(name))) => {
                match handle.presets().by_name(&name) {
                    Some(preset) => Note::Replace {
                        id: preset.id,
                        name,
                    },
                    None => Note::Error(error_text(&PresetError::Taken(name).into())),
                }
            }
            Err(error) => Note::Error(error_text(&error)),
        };
        let focus = match note {
            Note::Replace { .. } => self.eq_presets.confirm.clone(),
            Note::Error(_) => self.eq_presets.name.focus_handle(cx),
        };
        window.focus(&focus, cx);
        if let Some(saving) = &mut self.eq_presets.saving {
            saving.note = Some(note);
        }
        cx.notify();
    }

    /// The cells for the user's presets between the chips of `target`'s row and "Reset"
    /// (counted in `logic::master_eq_cells`).
    pub(super) fn render_preset_cells(
        &self,
        target: &EqTarget,
        shown: &EqShown,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let mut cells = vec![self.render_save_cell(target, shown, cx)];
        if !self.model.read(cx).presets.list().is_empty() {
            cells.push(self.render_edit_cell());
        }
        cells
    }

    fn render_edit_cell(&self) -> AnyElement {
        let button = Button::new("eq-edit-presets")
            .debug_selector(|| "eq-edit-presets".into())
            .label(t!("audio.equalizer.presets.edit"))
            .ghost()
            .xsmall()
            .w_full()
            .border_1()
            .track_focus(&self.eq_presets.edit_button)
            .tooltip(tooltip::text(t!("audio.equalizer.presets.edit_tooltip")));
        chip_cell().child(button).into_any_element()
    }

    fn render_save_cell(
        &self,
        target: &EqTarget,
        shown: &EqShown,
        cx: &Context<Self>,
    ) -> AnyElement {
        let open = self
            .eq_presets
            .saving
            .as_ref()
            .is_some_and(|saving| saving.target == *target);
        let nothing_to_save = !shown.on();
        let button = Button::new("eq-save-preset")
            .debug_selector(|| "eq-save-preset".into())
            .label(t!("audio.equalizer.presets.save"))
            .ghost()
            .xsmall()
            .w_full()
            .border_1()
            .track_focus(&self.eq_presets.save_button)
            .tooltip(tooltip::text(if nothing_to_save {
                t!("audio.equalizer.presets.save_flat_tooltip")
            } else {
                t!("audio.equalizer.presets.save_tooltip")
            }));
        // A popover opens for a disabled trigger too.
        if nothing_to_save && !open {
            return chip_cell().child(button.disabled(true)).into_any_element();
        }
        let (changed, content) = (cx.entity().downgrade(), cx.entity().downgrade());
        let target = target.clone();
        let popover = Popover::new("eq-save-popover")
            .anchor(Anchor::TopLeft)
            .trigger(button)
            .trigger_style(StyleRefinement::default().w_full())
            .track_focus(&self.eq_presets.name.focus_handle(cx))
            .w(px(POPOVER_WIDTH))
            .open(open)
            .on_open_change(move |open, window, cx| {
                let _ = changed.update(cx, |this, cx| {
                    if *open {
                        this.open_save(&target, window, cx);
                    } else {
                        this.close_save(window, cx);
                    }
                });
            })
            .content(move |_, _, cx| {
                content
                    .update(cx, |this, cx| this.render_save_form(cx))
                    .unwrap_or_else(|_| div().into_any_element())
            });
        chip_cell().child(popover).into_any_element()
    }

    fn render_save_form(&self, cx: &Context<Self>) -> AnyElement {
        let note = self
            .eq_presets
            .saving
            .as_ref()
            .and_then(|saving| saving.note.as_ref());
        let theme = cx.theme();
        let line = note.map(|note| {
            let text = SharedString::from(note.text());
            let color = match note {
                Note::Error(_) => theme.danger,
                Note::Replace { .. } => theme.foreground,
            };
            div()
                .debug_selector(|| "eq-save-note".into())
                .id("eq-save-note")
                .role(Role::Alert)
                .aria_label(text.clone())
                .text_size(px(tokens::TEXT_BODY))
                .text_color(color)
                .child(text)
        });
        let asks = matches!(note, Some(Note::Replace { .. }));
        let (label, name) = confirm_names(note);
        v_flex()
            .debug_selector(|| "eq-save-form".into())
            .gap_2()
            .child(
                div()
                    .text_size(px(tokens::TEXT_BODY))
                    .child(t!("audio.equalizer.presets.save_tooltip")),
            )
            .child(
                div()
                    .debug_selector(|| "eq-save-name".into())
                    // Passed on, the key would reach the field as text and take what is selected.
                    .on_action(|_: &Enter, _, _| {})
                    .child(
                        Input::new(&self.eq_presets.name)
                            .small()
                            .aria_label(field_name(note)),
                    ),
            )
            .children(line)
            .child(
                h_flex()
                    .gap_1()
                    .justify_end()
                    .child(
                        Button::new("eq-save-cancel")
                            .debug_selector(|| "eq-save-cancel".into())
                            .small()
                            .ghost()
                            .label(t!("audio.equalizer.presets.cancel"))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.close_save(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("eq-save-confirm")
                            .debug_selector(|| "eq-save-confirm".into())
                            .small()
                            .primary()
                            .track_focus(&self.eq_presets.confirm)
                            .label(label)
                            .accessibility_label(name)
                            .on_click(cx.listener(
                                move |this, event: &gpui::ClickEvent, window, cx| {
                                    // The second half of a double click on "Save" answers no question.
                                    if !(asks && event.click_count() > 1) {
                                        this.confirm_save(window, cx)
                                    }
                                },
                            )),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
pub(super) mod tests {
    use toolcrab_ui::i18n::{LANGUAGES, text_in};

    use super::*;
    use crate::service::{EqSetting, SavedCurve, SavedEq};
    use crate::ui::graph_view::tests::width;
    use crate::ui::logic::EQ_CHIP_MIN_WIDTH;

    impl EqPresets {
        pub(in crate::ui) fn typed(&self, cx: &gpui::App) -> String {
            self.name.read(cx).value().to_string()
        }

        pub(in crate::ui) fn set_typed(&self, name: &str, window: &mut Window, cx: &mut gpui::App) {
            let name = name.to_string();
            self.name
                .update(cx, |field, cx| field.set_value(name, window, cx));
        }

        pub(in crate::ui) fn open(&self) -> bool {
            self.saving.is_some()
        }

        pub(in crate::ui) fn note_text(&self) -> Option<String> {
            self.saving.as_ref()?.note.as_ref().map(Note::text)
        }
    }

    pub(in crate::ui) fn at_save_button(section: &MixerSection, window: &Window) -> bool {
        section.eq_presets.save_button.is_focused(window)
    }

    #[test]
    fn every_refusal_has_its_own_words() {
        let preset = |error| error_text(&PresetChangeError::Preset(error));
        assert_eq!(preset(PresetError::Empty), "Type a name.");
        assert_eq!(preset(PresetError::TooLong), "Use at most 24 characters.");
        assert_eq!(
            preset(PresetError::Control),
            "The name has a hidden character. Type it again."
        );
        assert_eq!(
            preset(PresetError::Taken("Night".into())),
            "You already have a preset with this name."
        );
        assert_eq!(
            preset(PresetError::Reserved),
            "This name belongs to a built-in preset."
        );
        assert_eq!(
            preset(PresetError::Full),
            "You have 12 presets. That is the limit. Delete one to save another."
        );
        assert_eq!(
            preset(PresetError::Unknown),
            "This preset does not exist any more."
        );
        assert_eq!(
            error_text(&PresetChangeError::Flat),
            "Change the curve first"
        );
        let refused = PresetChangeError::Refused("the master is off".into());
        assert_eq!(error_text(&refused), "the master is off");
    }

    #[test]
    fn a_screen_reader_hears_the_error_with_the_field_and_the_question_with_replace() {
        let error = Note::Error("Type a name.".into());
        let ask = Note::Replace {
            id: 1,
            name: "Night".into(),
        };
        assert_eq!(field_name(None), "Preset name");
        assert_eq!(field_name(Some(&error)), "Preset name. Type a name.");
        assert_eq!(field_name(Some(&ask)), "Preset name");
        let save = ("Save".to_string(), "Save".to_string());
        assert_eq!(confirm_names(None), save);
        assert_eq!(confirm_names(Some(&error)), save);
        let (label, name) = confirm_names(Some(&ask));
        assert_eq!(label, "Replace");
        assert_eq!(
            name,
            "Replace. “Night” already exists. Replace it? It changes in every app that uses it."
        );
    }

    #[test]
    fn a_curve_comes_from_the_preset_that_plays_or_that_its_edit_started_from() {
        let saved = EqChoice::Saved(SavedEq {
            id: 3,
            curve: SavedCurve::Bands([1; 10]),
        });
        let master = |choice| EqShown::of_master(EqSetting::default().with_choice(choice));
        let follows = |choice| EqShown {
            own: None,
            follow_offered: true,
            ..master(choice)
        };
        for (shown, origin, from) in [
            (master(saved), None, Some(3)),
            (master(saved), Some(5), Some(3)),
            (follows(saved), Some(5), Some(3)),
            (master(EqChoice::Custom), Some(5), Some(5)),
            (master(EqChoice::Points), Some(5), Some(5)),
            (master(EqChoice::Custom), None, None),
            (follows(EqChoice::Custom), Some(5), None),
            (master(EqChoice::default()), Some(5), None),
        ] {
            assert_eq!(source_preset(&shown, origin), from, "{shown:?}, {origin:?}");
        }
    }

    #[test]
    fn the_labels_of_the_cells_fit_the_narrowest_one_in_every_language() {
        // The button's padding and border on both sides; its text is 12 points.
        let room = EQ_CHIP_MIN_WIDTH - 2.0 * (4.0 + 1.0);
        for language in LANGUAGES {
            for key in ["save", "edit"] {
                let key = format!("audio.equalizer.presets.{key}");
                let label = text_in(language.code, &key, &[]);
                let wide = width(&label, 12.0);
                assert!(wide <= room, "{}: {wide} of {room}: {label}", language.code);
            }
        }
    }
}
