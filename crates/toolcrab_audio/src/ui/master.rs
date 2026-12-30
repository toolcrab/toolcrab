//! The master rows above the apps: the speakers, the input picker and the microphone, each a mute
//! toggle, an optional meter slot, a slider and the percent ([`logic::master_rows`] picks what
//! shows). Their columns line up with the app rows'.

use toolcrab_platform::AudioSide;

use super::*;
use crate::service::device_percent;
use logic::{
    CurrentDevice, MASTER_ROW_HEIGHT, MasterRows, ROW_PART_GAP, input_name, input_tooltip,
    listen_tooltip,
};

/// Three 2 pt bars with 1 pt between them ([`level_indicator`]).
const INDICATOR_WIDTH: f32 = 8.0;

/// The sliders of the speakers and the microphone (0–100 %).
pub(super) struct MasterSliders {
    speakers: Entity<SliderState>,
    mic: Entity<SliderState>,
    /// The side whose slider is being dragged, and its level when the drag began.
    dragging: Option<(AudioSide, Option<Level>)>,
    _events: [Subscription; 2],
}

impl MasterSliders {
    pub(super) fn new(window: &mut Window, cx: &mut Context<MixerSection>) -> Self {
        let slider = |side: AudioSide, cx: &mut Context<MixerSection>| {
            let state = cx.new(|_| {
                SliderState::new()
                    .min(0.0)
                    .max(100.0)
                    .step(1.0)
                    .default_value(0.0)
            });
            let events = cx.subscribe_in(&state, window, move |this, state, event, window, cx| {
                this.on_master_slider(side, state, event, window, cx);
            });
            (state, events)
        };
        let (speakers, speakers_events) = slider(AudioSide::Output, cx);
        let (mic, mic_events) = slider(AudioSide::Input, cx);
        Self {
            speakers,
            mic,
            dragging: None,
            _events: [speakers_events, mic_events],
        }
    }

    pub(super) fn state(&self, side: AudioSide) -> &Entity<SliderState> {
        match side {
            AudioSide::Output => &self.speakers,
            AudioSide::Input => &self.mic,
        }
    }
}

impl AudioModel {
    /// The master rows that show in the `strips` layout or in rows: in rows none while the
    /// device controls are closed; the strips always show them.
    pub(super) fn master_rows(&self, strips: bool) -> MasterRows {
        self.device_rows()
            .when_open(strips || self.handle.device_controls_open())
    }

    /// The master rows for this OS, the devices now and the listening choice, open or not.
    pub(super) fn device_rows(&self) -> MasterRows {
        let (_, output) = self.handle.outputs();
        let (inputs, input) = self.handle.inputs();
        logic::master_rows(
            &self.handle.capabilities(),
            output.is_some(),
            input.is_some(),
            !inputs.is_empty(),
            self.handle.mic_listening(),
        )
    }

    /// Opens or closes the device controls and saves the choice.
    pub(super) fn set_device_controls_open(&mut self, open: bool, cx: &mut Context<Self>) {
        self.handle.set_device_controls_open(open);
        if let Some(save) = self.on_controls_change.clone() {
            save(open, cx);
        }
        cx.notify();
    }

    /// Whether the microphone notice shows under the mic row ([`logic::mic_access_notice`]).
    pub(super) fn mic_notice(&self, rows: MasterRows) -> bool {
        logic::mic_access_notice(rows, self.handle.level_error(AudioSide::Input).as_ref())
    }

    /// Turns the microphone's level on or off and saves the choice.
    fn set_listening(&mut self, on: bool, cx: &mut Context<Self>) {
        self.handle.set_mic_listening(on);
        if let Some(save) = self.on_listen_change.clone() {
            save(on, cx);
        }
        cx.notify();
    }
}

impl MixerSection {
    fn on_master_slider(
        &mut self,
        side: AudioSide,
        state: &Entity<SliderState>,
        event: &SliderEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            SliderEvent::Change(value) => {
                let percent = value.end().round();
                let handle = self.model.read(cx).handle.clone();
                self.master.dragging = logic::drag_after_change(
                    self.master.dragging.take(),
                    side,
                    drags(self.pressed, window),
                    || handle.device_level(side),
                );
                if value.end() != percent {
                    state.update(cx, |state, cx| state.set_value(percent, window, cx));
                }
                let start = self.master.dragging.and_then(|(_, start)| start);
                if let Err(error) = handle.drag_device_volume(side, percent / 100.0, start) {
                    log::error!("{error}");
                }
                cx.notify();
            }
            SliderEvent::Release(_) => {
                self.master.dragging = None;
                cx.notify();
            }
        }
    }

    /// Moves the master sliders to the devices' volumes (changed by the volume keys too),
    /// unless the pointer holds them. Without a known volume a slider goes to 0 and its drag ends.
    ///
    /// Decision record: `docs/adr/0036-audio-shown-state.md`.
    pub(super) fn sync_master_sliders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self.model.read(cx).handle.clone();
        for side in [AudioSide::Output, AudioSide::Input] {
            let volume = handle.device_volume(side);
            let percent = volume.map_or(0.0, |volume| f32::from(device_percent(volume)));
            let state = self.master.state(side).clone();
            let mut dragged = self
                .master
                .dragging
                .is_some_and(|(dragged, _)| dragged == side);
            if dragged && volume.is_none() {
                self.master.dragging = None;
                dragged = false;
            }
            if !dragged && state.read(cx).value().end() != percent {
                state.update(cx, |state, cx| state.set_value(percent, window, cx));
            }
        }
    }

    /// The master rows that show, top to bottom; the open device `extra` row (the output's
    /// balance or the master equalizer) goes under the speakers.
    pub(super) fn render_master(
        &self,
        rows: MasterRows,
        layout: RowLayout,
        extra: Option<gpui::AnyElement>,
        cx: &Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        let speakers = rows
            .speakers
            .then(|| self.master_row(AudioSide::Output, rows, layout, cx));
        let picker = rows.input_picker.then(|| {
            h_flex()
                .h(px(MASTER_ROW_HEIGHT))
                .flex_none()
                .min_w_0()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .child(device_picker(
                            &self.model,
                            "mixer-input",
                            AudioSide::Input,
                            true,
                            cx,
                        )),
                )
                .into_any_element()
        });
        let mic = rows
            .mic
            .then(|| self.master_row(AudioSide::Input, rows, layout, cx));
        let mic_notice = self
            .model
            .read(cx)
            .mic_notice(rows)
            .then(|| render_notice(microphone_notice(), cx).into_any_element());
        [speakers, extra, picker, mic, mic_notice]
            .into_iter()
            .flatten()
            .collect()
    }

    /// The mute button of `side`'s device (danger while muted) and the device's label; `id`
    /// prefixes the button's id.
    pub(super) fn master_mute(
        &self,
        side: AudioSide,
        id: &str,
        cx: &Context<Self>,
    ) -> (Button, String) {
        let handle = &self.model.read(cx).handle;
        let mute = handle.device_mute(side);
        let device = handle.default_device(side);
        let (label, (tooltip, muted, disabled), icon) = match side {
            AudioSide::Output => {
                let state = logic::mute_all_button(&mute, &device);
                let icon = if state.1 {
                    Lucide::VolumeX
                } else {
                    Lucide::Volume2
                };
                (t!("audio.master.speakers"), state, icon)
            }
            AudioSide::Input => {
                let state = logic::mic_button(&mute, &device);
                let icon = if state.1 { Lucide::MicOff } else { Lucide::Mic };
                (t!("audio.master.microphone"), state, icon)
            }
        };
        #[cfg(test)]
        super::tests::MUTE_TOOLTIPS
            .with_borrow_mut(|texts| texts.insert(format!("{id}-mute"), tooltip.clone()));
        let model = self.model.clone();
        let mute = icon_button(SharedString::from(format!("{id}-mute")), icon, tooltip)
            .debug_selector(|| format!("{id}-mute"))
            .flex_none()
            .when(muted, |this| this.danger())
            .disabled(disabled)
            .on_first_click(move |_, _, cx| {
                toggle_device_mute(&model, side, cx);
            });
        (mute, label)
    }

    /// The button that turns the microphone's level on or off, lit while on.
    pub(super) fn listen_button(&self, cx: &Context<Self>) -> Button {
        let on = self.model.read(cx).handle.mic_listening();
        let model = self.model.clone();
        icon_button("master-listen", Lucide::AudioLines, listen_tooltip(on))
            .debug_selector(|| "master-listen".into())
            .flex_none()
            .selected(on)
            .on_first_click(move |_, _, cx| {
                model.update(cx, |model, cx| model.set_listening(!on, cx));
            })
    }

    /// The speakers row's button that opens the master equalizer's row; `None` where no app
    /// equalizer is offered and while the master is turned off. `id` is the row's.
    fn master_equalizer_button(&self, id: &str, cx: &Context<Self>) -> Option<gpui::Div> {
        let model = self.model.read(cx);
        let open = model.extra_open == Some(ExtraRow::MasterEqualizer);
        let master = model.master_equalizer;
        let lit = logic::master_equalizer_button(model.handle.master_equalizer_offered(), open)?;
        let toggle = self.model.clone();
        let processed = self.processed(processing::Subject::Master, cx);
        let button = equalizer_button(
            "master-equalizer".into(),
            logic::master_equalizer_tooltip(master.choice, &model.presets),
            processed,
        );
        let button =
            lit_while_open(button, "master-equalizer", lit).on_first_click(move |_, _, cx| {
                toggle.update(cx, |model, cx| {
                    model.toggle_extra(ExtraRow::MasterEqualizer, cx)
                });
            });
        Some(with_processed_bar(button, id, processed, cx))
    }

    /// Decision record: `docs/adr/0034-audio-mixer-layout.md`.
    fn master_row(
        &self,
        side: AudioSide,
        rows: MasterRows,
        layout: RowLayout,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let theme = cx.theme();
        let handle = self.model.read(cx).handle.clone();
        let id = match side {
            AudioSide::Output => "master-speakers",
            AudioSide::Input => "master-mic",
        };
        let (mute, label) = self.master_mute(side, id, cx);
        let owner = label.clone();
        let lead = h_flex()
            .w(px(lead_width(layout)))
            .flex_none()
            .gap_1()
            .items_center()
            .child(mute)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(tokens::TEXT_SMALL))
                    .child(label.clone()),
            )
            .children(
                rows.meter_slot
                    .then(|| self.meter_slot(side, rows, cx).into_any_element()),
            );
        let volume = handle.device_volume(side);
        let slider = tracking_press(div().id(SharedString::from(format!("{id}-slider"))), cx)
            .flex_1()
            .min_w_0()
            .child(
                named_slider(self.master.state(side), logic::device_volume_name(side))
                    .disabled(volume.is_none()),
            )
            .tooltip(move |window, cx| {
                Tooltip::new(toolcrab_ui::tooltip::text(label.clone())).build(window, cx)
            });
        let percent = div()
            .w(px(PERCENT_WIDTH))
            .flex_none()
            .text_right()
            .font_family(theme.mono_font_family.clone())
            .text_size(px(tokens::TEXT_SMALL))
            .text_color(theme.muted_foreground)
            .children(volume.map(|volume| percent_text(device_percent(volume))));
        let db = div()
            .w(px(DB_WIDTH))
            .flex_none()
            .font_family(theme.mono_font_family.clone())
            .text_size(px(tokens::TEXT_SMALL))
            .text_color(theme.muted_foreground)
            .children(volume.and_then(|volume| {
                logic::device_db_note(device_percent(volume), handle.device_volume_db(side))
            }));
        let equalizer = match side {
            AudioSide::Output => self.master_equalizer_button(id, cx),
            AudioSide::Input => None,
        };
        let equalizer_offered = self.model.read(cx).handle.master_equalizer_offered();
        let blank = || div().size(px(tokens::ICON_BUTTON)).flex_none();
        owner_group(h_flex().id(SharedString::from(format!("{id}-row"))), owner)
            .h(px(MASTER_ROW_HEIGHT))
            .flex_none()
            .px_1()
            .gap_1()
            .items_center()
            .child(lead)
            .child(slider)
            .child(percent)
            .map(|this| match layout {
                RowLayout::Wide => this.child(db).child(
                    h_flex()
                        .w(px(self.model.read(cx).handle.row_slots().width()))
                        .flex_none()
                        .gap(px(ROW_PART_GAP))
                        .when_some(equalizer, |this, button| {
                            this.child(blank()).child(blank()).child(button)
                        }),
                ),
                RowLayout::Narrow => {
                    this.when(equalizer_offered, |this| {
                        this.child(equalizer.map_or_else(
                            || blank().into_any_element(),
                            IntoElement::into_any_element,
                        ))
                    })
                }
            })
            .into_any_element()
    }

    /// The listening button's place (a blank on the speakers row) and the level: the same
    /// width in every state, so nothing moves when listening starts.
    fn meter_slot(&self, side: AudioSide, rows: MasterRows, cx: &Context<Self>) -> gpui::Div {
        let theme = cx.theme();
        let shows_meter = match side {
            AudioSide::Output => rows.speakers_meter,
            AudioSide::Input => rows.mic_meter,
        };
        let level = self.device_levels.get(&side).copied().unwrap_or(0.0);
        let bars = bar_heights(level, bar_time(self.epoch.elapsed())).filter(|_| shows_meter);
        let meter = h_flex()
            .w(px(INDICATOR_WIDTH))
            .flex_none()
            .justify_end()
            .when_some(bars, |this, bars| {
                this.child(level_indicator(bars, theme.success))
            });
        let button = match side {
            AudioSide::Input if rows.listen_button => self.listen_button(cx).into_any_element(),
            _ => div()
                .size(px(tokens::ICON_BUTTON))
                .flex_none()
                .into_any_element(),
        };
        h_flex()
            .flex_none()
            .gap_1()
            .items_center()
            .child(button)
            .child(meter)
    }
}

/// Mutes or unmutes `side`'s device (the speakers' button mutes every app), as its mute button
/// does, without waiting for the audio server; true when the change was accepted.
pub(super) fn toggle_device_mute(
    model: &Entity<AudioModel>,
    side: AudioSide,
    cx: &mut App,
) -> bool {
    let handle = model.read(cx).handle.clone();
    let result = match side {
        AudioSide::Output => handle.mute_all(None),
        AudioSide::Input => handle.mic_mute(None),
    };
    if let Err(error) = &result {
        log::error!("{error}");
    }
    model.update(cx, |model, cx| model.refresh(cx));
    result.is_ok()
}

/// The width of an app row's grip, icon and name, so a master slider starts where theirs do.
fn lead_width(layout: RowLayout) -> f32 {
    let name = match layout {
        RowLayout::Narrow => NARROW_NAME_WIDTH,
        RowLayout::Wide => NAME_WIDTH,
    };
    toolcrab_ui::sortable::GRIP_SIZE + tokens::APP_ICON + name + 2.0 * ROW_PART_GAP
}

/// The default device picker of `side`: the current device's icon (and name), a menu of the
/// devices; for the output only the icon and name where it cannot be chosen
/// ([`toolcrab_platform::Capability::OutputChoice`]). The input picker is shown only where the
/// input can be chosen ([`toolcrab_platform::Capability::InputChoice`], see
/// [`logic::master_rows`]). With the name it fills the width of its parent, which must be a block
/// (`div()`) of definite width, and cuts a long name with an ellipsis.
///
/// Decision record: `docs/adr/0031-audio-gpui-workarounds.md`.
pub(super) fn device_picker(
    model: &Entity<AudioModel>,
    id: &'static str,
    side: AudioSide,
    with_name: bool,
    cx: &App,
) -> gpui::AnyElement {
    let handle = model.read(cx).handle.clone();
    let list = move |handle: &AudioHandle| match side {
        AudioSide::Output => handle.outputs(),
        AudioSide::Input => handle.inputs(),
    };
    let current = CurrentDevice::of(&handle.default_device(side), &list(&handle).0);
    let choosable = side == AudioSide::Input
        || handle
            .capabilities()
            .offers(Some(toolcrab_platform::Capability::OutputChoice));
    let (icon, tooltip, name) = match side {
        AudioSide::Output => (
            current.output_icon(),
            logic::output_tooltip(&current, choosable),
            logic::output_name(&current),
        ),
        AudioSide::Input => (Lucide::Mic, input_tooltip(&current), input_name(&current)),
    };
    #[cfg(test)]
    super::tests::DEVICE_TEXTS
        .with_borrow_mut(|texts| texts.insert(id, (name.clone(), tooltip.clone())));
    let button = Button::new(id)
        .icon(icon)
        .ghost()
        .small()
        .tab_stop(choosable)
        .tooltip(toolcrab_ui::tooltip::text(tooltip))
        .when(with_name, |this| {
            this.accessibility_label(name.clone())
                .child(div().flex_1().min_w_0().truncate().child(name))
        });
    if !choosable {
        return button.into_any_element();
    }
    button
        .menu_on_first_click(Anchor::TopLeft, move |menu, _, _| {
            let handle = handle.clone();
            let (devices, default) = list(&handle);
            let lines = logic::default_device_menu(&devices, default.as_deref());
            device_menu(
                menu,
                lines,
                Rc::new(move |uid, _| {
                    let Some(uid) = uid else { return };
                    let result = match side {
                        AudioSide::Output => handle.set_default_output(&uid),
                        AudioSide::Input => handle.set_default_input(&uid),
                    };
                    if let Err(error) = result {
                        log::error!("{error}");
                    }
                }),
            )
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::super::tests::running_model;
    use super::*;
    use crate::tests::plug_in_mic;
    use toolcrab_platform::AudioSource as _;

    const SIDES: [AudioSide; 2] = [AudioSide::Output, AudioSide::Input];

    #[gpui::test]
    fn a_master_slider_never_keeps_the_volume_of_the_device_before(cx: &mut gpui::TestAppContext) {
        let file = r#"{"version":1,"apps":{}}"#;
        let (with, model) = running_model("au-ui-master-volume", file, true, true, cx);
        with.source.set_volume(AudioSide::Output, 0.4).unwrap();
        plug_in_mic(&with);
        let (without, _) = running_model("au-ui-master-no-volume", file, true, true, cx);
        assert!(without.handle.outputs().1.is_some(), "a device is there");
        assert_eq!(
            SIDES.map(|side| without.handle.device_volume(side)),
            [None; 2]
        );

        for layout in [MixerLayout::Rows, MixerLayout::Strips] {
            let shown = model.clone();
            model.update(cx, |model, _| model.handle = without.handle.clone());
            let (section, cx) = cx.add_window_view(|window, cx| {
                MixerSection::new(shown, 800.0, Presentation::Window, window, cx)
            });
            let mut values = |handle: &AudioHandle, dragging: Option<AudioSide>| {
                section.update(cx, |section, cx| {
                    section.master.dragging = dragging.map(|side| (side, None));
                    section.model.update(cx, |model, cx| {
                        model.layout = layout;
                        model.handle = handle.clone();
                        model.refresh(cx);
                    });
                });
                cx.update(|window, cx| window.draw(cx).clear(cx));
                section.read_with(cx, |section, cx| {
                    let value = |side| section.master.state(side).read(cx).value().end();
                    (SIDES.map(value), section.master.dragging.is_some())
                })
            };
            let own = ([40.0, 50.0], false);
            let none = ([0.0, 0.0], false);
            assert_eq!(values(&without.handle, None), none, "none from the start");
            assert_eq!(values(&with.handle, None), own, "{layout:?}");
            assert_eq!(values(&without.handle, None), none, "{layout:?}");
            assert_eq!(values(&with.handle, None), own, "{layout:?}: back again");
            for side in SIDES {
                let held = values(&without.handle, Some(side));
                assert_eq!(held, none, "{layout:?}: gone while {side:?} is dragged");
                assert_eq!(values(&with.handle, None), own, "{layout:?}: back again");
            }
            cx.update(|window, _| window.remove_window());
        }
        let volumes = SIDES.map(|side| with.handle.device_volume(side));
        assert_eq!(volumes, [Some(0.4), Some(0.5)], "no device was changed");
    }
}
