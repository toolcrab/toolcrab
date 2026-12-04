//! How the island draws an `Attention`: the theme colour of its tone, which one mark pulses,
//! when a `Once` pulse began, and the mark of the app's attention items. Pure; the caller
//! passes the animation clock (seconds).

use std::cmp::Reverse;

use crate::service::spring::Time;

use toolcrab_core::notice::{Activity, Attention, Glyph, Label, Priority, Pulse, Tone};
use toolcrab_ui::attention::{self as items, State};

/// The id of the mark of the app's attention items (`mark`).
pub const MARK: &str = "attention";

/// One breath, in seconds of the animation clock.
pub const BREATH: f32 = 1.8;
/// The breaths of a `Once` pulse.
pub const ONCE_BREATHS: f32 = 3.0;
/// The share of the tone at the dim end of a breath; the rest is the background.
pub const DIM: f32 = 0.4;
/// The opacity of the glow at the dim and at the bright end of a breath.
pub const GLOW: (f32, f32) = (0.25, 0.8);

/// The theme's colours of the tones (`info`, `warning`, `danger`).
#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub info: gpui::Hsla,
    pub warning: gpui::Hsla,
    pub error: gpui::Hsla,
}

impl Palette {
    pub fn of(&self, tone: Tone) -> gpui::Hsla {
        match tone {
            Tone::Info => self.info,
            Tone::Warning => self.warning,
            Tone::Error => self.error,
        }
    }
}

/// What a mark shows: an activity's id or a notice's kind, which keys its `Once` pulse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Activity(&'static str),
    Notice(&'static str),
}

/// How a mark (an ear glyph, a strip segment) draws.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MarkLook {
    pub colour: gpui::Hsla,
    /// The glow around it; fully transparent for none.
    pub glow: gpui::Hsla,
}

/// How a mark with an attention moves now.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Breath {
    /// Its tone, no glow.
    Still,
    /// Pulsing without motion (reduce motion, or `[island] pulse_for_attention` off): its full
    /// tone with the bright glow.
    Glowing,
    /// Pulsing, this many seconds into its pulse.
    At(f32),
}

/// The pulse the island draws for `attention`: an `Error` never pulses for ever.
pub fn drawn_pulse(attention: Attention) -> Pulse {
    match attention {
        Attention {
            tone: Tone::Error,
            pulse: Pulse::Continuous,
        } => Pulse::Once,
        Attention { pulse, .. } => pulse,
    }
}

/// Whether `attention`, whose pulse began `since` seconds ago, still pulses.
pub fn pulses(attention: Attention, since: f32) -> bool {
    match drawn_pulse(attention) {
        Pulse::Steady => false,
        Pulse::Once => since < ONCE_BREATHS * BREATH,
        Pulse::Continuous => true,
    }
}

/// The one mark that may pulse among `marks` (the tone of each that pulses now, `None` for the
/// others), in the order drawn: the highest tone, among equals the first.
pub fn pulsing_mark(marks: &[Option<Tone>]) -> Option<usize> {
    marks
        .iter()
        .enumerate()
        .filter_map(|(index, tone)| tone.map(|tone| (index, tone)))
        .min_by_key(|(index, tone)| (Reverse(*tone), *index))
        .map(|(index, _)| index)
}

/// How a mark with `attention`, `since` seconds into its pulse, moves: only the `chosen` one
/// (`pulsing_mark`) while its pulse lasts; without `motion` it glows instead of breathing.
pub fn breath(attention: Attention, since: f32, chosen: bool, motion: bool) -> Breath {
    if !chosen || !pulses(attention, since) {
        Breath::Still
    } else if motion {
        Breath::At(since)
    } else {
        Breath::Glowing
    }
}

/// The look of a mark over `background`: without a tone its own `active` colour without glow;
/// with one the tone's colour, which while breathing goes, eased, from the tone mixed toward
/// `background` (at the start of each breath) to the full tone (half a breath in), its glow in
/// step.
pub fn mark_look(
    tone: Option<Tone>,
    breath: Breath,
    active: gpui::Hsla,
    palette: &Palette,
    background: gpui::Hsla,
) -> MarkLook {
    let Some(tone) = tone else {
        return MarkLook {
            colour: active,
            glow: gpui::transparent_black(),
        };
    };
    let colour = palette.of(tone);
    let depth = match breath {
        Breath::Still => {
            return MarkLook {
                colour,
                glow: gpui::transparent_black(),
            };
        }
        Breath::Glowing => 1.0,
        Breath::At(since) => 0.5 - 0.5 * (since * std::f32::consts::TAU / BREATH).cos(),
    };
    let share = DIM + (1.0 - DIM) * depth;
    MarkLook {
        colour: background.blend(colour.opacity(share)),
        glow: colour.opacity(GLOW.0 + (GLOW.1 - GLOW.0) * depth),
    }
}

/// When each pulse began, by the mark that shows it and its attention, in seconds of the
/// animation clock.
#[derive(Debug, Default)]
pub struct PulseClock {
    started: Vec<(Source, Attention, Time)>,
}

impl PulseClock {
    /// Forgets each pulse whose attention is no longer `raised` (cleared or changed), then starts
    /// at `now` each raised one `drawn` for the first time. A raised one that is not drawn (the
    /// island is open, the activities are hidden) keeps its start. The `MARK` keeps its start
    /// across a change of its attention: only a new item restarts it (`restart`).
    pub fn sync(
        &mut self,
        raised: &[(Source, Attention)],
        drawn: &[(Source, Attention)],
        now: Time,
    ) {
        self.started.retain_mut(|(source, attention, _)| {
            let still = raised
                .iter()
                .find(|(s, a)| s == source && (a == attention || *s == Source::Activity(MARK)));
            if let Some((_, raised)) = still {
                *attention = *raised;
            }
            still.is_some()
        });
        for mark in drawn {
            let known = self
                .started
                .iter()
                .any(|(source, attention, _)| (*source, *attention) == *mark);
            if !known && raised.contains(mark) {
                self.started.push((mark.0, mark.1, now));
            }
        }
    }

    /// Forgets the pulse of `source`, so it starts again when next drawn.
    pub fn restart(&mut self, source: Source) {
        self.started.retain(|(started, _, _)| *started != source);
    }

    /// Seconds since the pulse of `source` with `attention` began; `None` before it is drawn.
    pub fn since(&self, source: Source, attention: Attention, now: Time) -> Option<f32> {
        self.started
            .iter()
            .find(|(s, a, _)| (*s, *a) == (source, attention))
            .map(|(_, _, at)| (now - at).max(0.0) as f32)
    }

    /// When the earliest `Once` pulse still running ends; `None` when none runs.
    pub fn next_once_end(&self, now: Time) -> Option<Time> {
        self.started
            .iter()
            .filter(|(_, attention, _)| drawn_pulse(*attention) == Pulse::Once)
            .map(|(_, _, at)| at + f64::from(ONCE_BREATHS * BREATH))
            .filter(|end| *end > now)
            .reduce(f64::min)
    }
}

/// The items of `model` the closed island's mark stands for: those whose cause no activity
/// on the board shows (`shown`: the ids of the board's other activities).
pub fn marked_items<'a>(model: &'a items::Attention, shown: &[&str]) -> Vec<&'a items::Item> {
    model
        .items()
        .iter()
        .filter(|item| !item.shown_by(shown))
        .collect()
}

/// The closed island's mark for the app's attention `model`, `shown` being the ids of the
/// board's other activities: none without items they leave (`marked_items`); else,
/// pulsing once, the icon and colour of the highest tone of those items, with their count as
/// its text.
pub fn mark(model: &items::Attention, shown: &[&str]) -> Option<Activity> {
    let marked = marked_items(model, shown);
    let tone = marked.iter().map(|item| item.tone).max()?;
    Some(Activity {
        id: MARK,
        glyph: Glyph::Attention(tone),
        text: Some(Label::plural(
            "attention.button.tooltip",
            marked.len() as u64,
        )),
        priority: Priority::Low,
        left: None,
        attention: Some(Attention {
            tone,
            pulse: Pulse::Once,
        }),
    })
}

/// Whether `now` holds an item `before` did not (by `Item::state`), for which the mark shows
/// and pulses again.
pub fn has_new(before: &[State], now: &[State]) -> bool {
    now.iter().any(|state| !before.contains(state))
}

/// How long the closed island shows its mark after a new item, in seconds: one `Once` pulse.
pub const MARK_SHOWN: f32 = ONCE_BREATHS * BREATH;

/// Whether the closed island shows its mark at `now`, the last new item having come at `new`
/// (both on the animation clock); never before a new item.
pub fn mark_shown(new: Option<Time>, now: Time) -> bool {
    new.is_some_and(|at| now - at < f64::from(MARK_SHOWN))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PALETTE: Palette = Palette {
        info: gpui::Hsla {
            h: 212.0 / 360.0,
            s: 0.9,
            l: 0.55,
            a: 1.0,
        },
        warning: gpui::Hsla {
            h: 40.0 / 360.0,
            s: 0.9,
            l: 0.5,
            a: 1.0,
        },
        error: gpui::Hsla {
            h: 0.0,
            s: 0.85,
            l: 0.5,
            a: 1.0,
        },
    };
    const TONES: [Tone; 3] = [Tone::Info, Tone::Warning, Tone::Error];
    const PULSES: [Pulse; 3] = [Pulse::Steady, Pulse::Once, Pulse::Continuous];
    const ONCE_END: f32 = ONCE_BREATHS * BREATH;

    fn attention(tone: Tone, pulse: Pulse) -> Attention {
        Attention { tone, pulse }
    }

    fn close(a: gpui::Hsla, b: gpui::Hsla) -> bool {
        let (a, b) = (gpui::Rgba::from(a), gpui::Rgba::from(b));
        [(a.r, b.r), (a.g, b.g), (a.b, b.b), (a.a, b.a)]
            .iter()
            .all(|(x, y)| (x - y).abs() < 1e-3)
    }

    /// The look of the only mark, `attention`, `since` seconds into its pulse.
    fn alone(attention: Attention, since: f32, motion: bool) -> MarkLook {
        let breath = breath(attention, since, true, motion);
        mark_look(
            Some(attention.tone),
            breath,
            gpui::white(),
            &PALETTE,
            gpui::black(),
        )
    }

    fn steady(tone: Tone) -> MarkLook {
        MarkLook {
            colour: PALETTE.of(tone),
            glow: gpui::transparent_black(),
        }
    }

    #[test]
    fn no_attention_keeps_the_marks_own_colour_whatever_the_breath() {
        for breath in [Breath::Still, Breath::Glowing, Breath::At(0.9)] {
            for active in [gpui::white(), gpui::red(), PALETTE.info] {
                let look = mark_look(None, breath, active, &PALETTE, gpui::black());
                assert_eq!(look.colour, active, "{breath:?}");
                assert_eq!(look.glow.a, 0.0, "{breath:?}");
            }
        }
    }

    #[test]
    fn each_tone_takes_its_theme_colour() {
        assert_eq!(PALETTE.of(Tone::Info), PALETTE.info);
        assert_eq!(PALETTE.of(Tone::Warning), PALETTE.warning);
        assert_eq!(PALETTE.of(Tone::Error), PALETTE.error);
    }

    #[test]
    fn steady_is_the_tone_without_motion_or_glow_at_any_time() {
        for tone in TONES {
            for since in [0.0, BREATH / 4.0, BREATH / 2.0, ONCE_END, 100.0] {
                assert_eq!(
                    alone(attention(tone, Pulse::Steady), since, true),
                    steady(tone),
                    "{tone:?} at {since}"
                );
            }
        }
    }

    #[test]
    fn a_pulse_breathes_from_dim_through_the_middle_to_the_full_tone_with_its_glow() {
        for tone in TONES {
            for pulse in [Pulse::Once, Pulse::Continuous] {
                let at = |since| alone(attention(tone, pulse), since, true);
                let colour = PALETTE.of(tone);
                let dim = at(0.0);
                assert!(
                    close(dim.colour, gpui::black().blend(colour.opacity(DIM))),
                    "{tone:?} {pulse:?} starts dim"
                );
                assert!((dim.glow.a - GLOW.0).abs() < 1e-4);
                let middle = at(BREATH / 4.0);
                let middle_colour = gpui::black().blend(colour.opacity((1.0 + DIM) / 2.0));
                assert!(close(middle.colour, middle_colour), "{tone:?} {pulse:?}");
                assert!((middle.glow.a - (GLOW.0 + GLOW.1) / 2.0).abs() < 1e-3);
                let bright = at(BREATH / 2.0);
                assert!(close(bright.colour, colour), "{tone:?} {pulse:?} bright");
                assert!((bright.glow.a - GLOW.1).abs() < 1e-4);
                assert_eq!(
                    (bright.glow.h, bright.glow.s, bright.glow.l),
                    (colour.h, colour.s, colour.l),
                    "the glow is the tone"
                );
            }
        }
    }

    #[test]
    fn once_breathes_three_times_and_then_is_exactly_steady() {
        for tone in [Tone::Info, Tone::Warning] {
            let once = attention(tone, Pulse::Once);
            let last = ONCE_END - 1.0 / 120.0;
            assert!(
                pulses(once, last),
                "{tone:?}: the last frame of the third breath"
            );
            assert_ne!(alone(once, last, true), steady(tone));
            assert!(
                pulses(once, 2.0 * BREATH + BREATH / 2.0),
                "the third breath"
            );
            assert!(
                !pulses(once, ONCE_END),
                "{tone:?}: the first frame after it"
            );
            assert_eq!(breath(once, ONCE_END, true, true), Breath::Still);
            assert_eq!(alone(once, ONCE_END, true), steady(tone));
            assert_eq!(alone(once, 1000.0, true), steady(tone));
        }
        let continuous = attention(Tone::Warning, Pulse::Continuous);
        assert!(pulses(continuous, ONCE_END) && pulses(continuous, 1000.0));
    }

    #[test]
    fn an_error_never_pulses_for_ever() {
        let error = attention(Tone::Error, Pulse::Continuous);
        assert_eq!(drawn_pulse(error), Pulse::Once);
        assert!(pulses(error, ONCE_END - 0.01));
        assert!(!pulses(error, ONCE_END));
        assert_eq!(alone(error, 1000.0, true), steady(Tone::Error));
        for tone in TONES {
            for pulse in PULSES {
                let drawn = drawn_pulse(attention(tone, pulse));
                if (tone, pulse) != (Tone::Error, Pulse::Continuous) {
                    assert_eq!(drawn, pulse, "{tone:?} {pulse:?} unchanged");
                }
            }
        }
    }

    #[test]
    fn without_motion_a_pulse_is_the_full_tone_with_the_steady_glow() {
        for tone in TONES {
            for pulse in [Pulse::Once, Pulse::Continuous] {
                for since in [0.0, BREATH / 4.0, BREATH / 2.0, 3.3] {
                    let look = alone(attention(tone, pulse), since, false);
                    assert!(close(look.colour, PALETTE.of(tone)), "{tone:?} {pulse:?}");
                    assert!((look.glow.a - GLOW.1).abs() < 1e-4, "{since}");
                }
            }
            assert_eq!(
                alone(attention(tone, Pulse::Once), ONCE_END, false),
                steady(tone),
                "the glow ends with the pulse"
            );
            assert_eq!(
                alone(attention(tone, Pulse::Steady), 0.0, false),
                steady(tone)
            );
        }
    }

    #[test]
    fn at_most_one_mark_pulses_the_highest_tone_and_among_equals_the_first() {
        use Tone::*;
        assert_eq!(pulsing_mark(&[]), None);
        assert_eq!(pulsing_mark(&[None, None]), None, "none pulses");
        assert_eq!(pulsing_mark(&[None, Some(Info)]), Some(1), "a single one");
        assert_eq!(
            pulsing_mark(&[Some(Info), Some(Warning), Some(Error)]),
            Some(2)
        );
        assert_eq!(
            pulsing_mark(&[Some(Error), Some(Info), Some(Warning)]),
            Some(0)
        );
        assert_eq!(
            pulsing_mark(&[Some(Info), Some(Warning), None, Some(Warning)]),
            Some(1),
            "a tie: the first"
        );
        assert_eq!(pulsing_mark(&[Some(Info), Some(Info)]), Some(0));
    }

    #[test]
    fn a_mark_not_chosen_stays_still_in_its_own_tone() {
        let warning = attention(Tone::Warning, Pulse::Continuous);
        assert_eq!(breath(warning, 0.4, false, true), Breath::Still);
        assert_eq!(breath(warning, 0.4, false, false), Breath::Still);
        let look = mark_look(
            Some(Tone::Warning),
            Breath::Still,
            gpui::white(),
            &PALETTE,
            gpui::black(),
        );
        assert_eq!(look, steady(Tone::Warning));
    }

    const A: Source = Source::Activity("dictation.recording");
    const N: Source = Source::Notice("dictation");

    #[test]
    fn a_once_pulse_starts_when_first_drawn_and_keeps_its_start_while_raised() {
        let info = attention(Tone::Info, Pulse::Once);
        let mut clock = PulseClock::default();
        clock.sync(&[(A, info)], &[], 1.0);
        assert_eq!(clock.since(A, info, 1.0), None, "raised but not drawn yet");
        clock.sync(&[(A, info)], &[(A, info)], 2.0);
        assert_eq!(clock.since(A, info, 2.0), Some(0.0));
        clock.sync(&[(A, info)], &[(A, info)], 4.0);
        assert_eq!(
            clock.since(A, info, 4.0),
            Some(2.0),
            "raised again: not restarted"
        );
        clock.sync(&[(A, info)], &[], 5.0);
        clock.sync(&[(A, info)], &[(A, info)], 6.0);
        assert_eq!(
            clock.since(A, info, 6.0),
            Some(4.0),
            "hidden a while (the island open): not restarted"
        );
    }

    #[test]
    fn a_cleared_or_changed_attention_starts_again() {
        let info = attention(Tone::Info, Pulse::Once);
        let warning = attention(Tone::Warning, Pulse::Once);
        let mut clock = PulseClock::default();
        clock.sync(&[(A, info)], &[(A, info)], 1.0);
        clock.sync(&[], &[], 2.0);
        assert_eq!(clock.since(A, info, 2.0), None, "cleared");
        clock.sync(&[(A, info)], &[(A, info)], 3.0);
        assert_eq!(
            clock.since(A, info, 3.0),
            Some(0.0),
            "raised again: restarted"
        );
        clock.sync(&[(A, warning)], &[(A, warning)], 5.0);
        assert_eq!(clock.since(A, info, 5.0), None);
        assert_eq!(
            clock.since(A, warning, 5.0),
            Some(0.0),
            "another tone: restarted"
        );
        let steady = attention(Tone::Warning, Pulse::Steady);
        clock.sync(&[(A, steady)], &[(A, steady)], 6.0);
        assert_eq!(clock.since(A, steady, 6.0), Some(0.0), "another pulse too");
    }

    #[test]
    fn a_mark_drawn_but_no_longer_raised_does_not_start_and_sources_are_apart() {
        let error = attention(Tone::Error, Pulse::Once);
        let mut clock = PulseClock::default();
        clock.sync(&[], &[(N, error)], 1.0);
        assert_eq!(clock.since(N, error, 1.0), None, "fading out after it went");
        clock.sync(&[(N, error), (A, error)], &[(N, error)], 2.0);
        assert_eq!(clock.since(N, error, 2.0), Some(0.0));
        assert_eq!(
            clock.since(A, error, 2.0),
            None,
            "an activity is not the notice"
        );
    }

    #[test]
    fn the_next_once_end_is_the_earliest_running_one() {
        let once = attention(Tone::Info, Pulse::Once);
        let error = attention(Tone::Error, Pulse::Continuous);
        let continuous = attention(Tone::Warning, Pulse::Continuous);
        let mut clock = PulseClock::default();
        assert_eq!(clock.next_once_end(0.0), None);
        let raised = [(A, continuous), (N, once)];
        clock.sync(&raised, &raised, 1.0);
        let end = 1.0 + Time::from(ONCE_END);
        assert_eq!(clock.next_once_end(1.0), Some(end));
        assert_eq!(clock.next_once_end(end), None, "over");
        let raised = [(A, error), (N, once)];
        clock.sync(&raised, &raised, 3.0);
        assert_eq!(
            clock.next_once_end(3.0),
            Some(end),
            "an error counts as once"
        );
    }

    fn model(tones: &[(&'static str, &'static str, Tone)]) -> items::Attention {
        let mut model = items::Attention::default();
        for &(source, id, tone) in tones {
            let mut of: Vec<items::Item> = model
                .items()
                .iter()
                .filter(|item| item.source == source)
                .cloned()
                .collect();
            of.push(items::Item {
                source,
                id,
                count: None,
                file: None,
                agent: None,
                tone,
                text: id.into(),
                target: items::Target::Tool(source),
                // The paused recording's item, as dictation gives it.
                activity: (id == "dictation.paused").then_some(RECORDING),
                action: None,
                dismissible: false,
                version: None,
            });
            model.set(source, of);
        }
        model
    }

    const RECORDING: &str = "dictation.recording";

    fn marked(model: &items::Attention, shown: &[&str]) -> Option<(Glyph, Tone, Pulse, Label)> {
        mark(model, shown).map(|mark| {
            let attention = mark.shown_attention().expect("explained by its text");
            (
                mark.glyph,
                attention.tone,
                attention.pulse,
                mark.text.unwrap(),
            )
        })
    }

    #[test]
    fn without_items_there_is_no_mark_whatever_the_activities_show() {
        assert_eq!(marked(&model(&[]), &[]), None);
        assert_eq!(marked(&model(&[]), &[RECORDING]), None);
    }

    #[test]
    fn the_mark_takes_the_highest_tone_and_counts_the_items_of_every_source() {
        use Tone::*;
        let count = |n| Label::plural("attention.button.tooltip", n);
        let info = model(&[("homebrew", "homebrew.updates", Info)]);
        assert_eq!(
            marked(&info, &[]),
            Some((Glyph::Attention(Info), Info, Pulse::Once, count(1))),
            "information alone only pulses once"
        );
        let warning = model(&[
            ("homebrew", "homebrew.updates", Info),
            ("clipboard", "clipboard.likely_passwords", Warning),
        ]);
        assert_eq!(
            marked(&warning, &[]),
            Some((Glyph::Attention(Warning), Warning, Pulse::Once, count(2)))
        );
        let error = model(&[
            ("clipboard", "clipboard.likely_passwords", Warning),
            ("update", "update.failed", Error),
            ("homebrew", "homebrew.updates", Info),
        ]);
        assert_eq!(
            marked(&error, &[]),
            Some((Glyph::Attention(Error), Error, Pulse::Once, count(3)))
        );
        assert_eq!(
            marked(&info, &[RECORDING, "timer.running"]).map(|mark| mark.1),
            Some(Info),
            "another activity's attention does not raise the tone"
        );
    }

    #[test]
    fn one_cause_gives_one_mark_the_activity_that_shows_it() {
        use Tone::*;
        let count = |n| Label::plural("attention.button.tooltip", n);
        let paused = model(&[("dictation", "dictation.paused", Warning)]);
        assert_eq!(marked(&paused, &[RECORDING]), None, "the mic alone");
        assert_eq!(
            marked(&paused, &[]),
            Some((Glyph::Attention(Warning), Warning, Pulse::Once, count(1))),
            "the activity is not on the board"
        );
        let with_info = model(&[
            ("dictation", "dictation.paused", Warning),
            ("homebrew", "homebrew.updates", Info),
        ]);
        assert_eq!(
            marked(&with_info, &[RECORDING]),
            Some((Glyph::Attention(Info), Info, Pulse::Once, count(1))),
            "the mic, and the mark for Homebrew alone"
        );
        let with_error = model(&[
            ("dictation", "dictation.paused", Warning),
            ("update", "update.failed", Error),
        ]);
        assert_eq!(
            marked(&with_error, &[RECORDING]),
            Some((Glyph::Attention(Error), Error, Pulse::Once, count(1)))
        );
        let ids = |shown: &[&str]| -> Vec<&str> {
            marked_items(&with_error, shown)
                .iter()
                .map(|item| item.id)
                .collect()
        };
        assert_eq!(ids(&[RECORDING]), ["update.failed"]);
        assert_eq!(ids(&[]), ["dictation.paused", "update.failed"]);
        assert_eq!(with_error.count(), 2, "the button still counts both");
    }

    #[test]
    fn the_mark_shows_for_one_once_pulse_after_a_new_item() {
        let shown = Time::from(MARK_SHOWN);
        assert!(!mark_shown(None, 0.0), "items but nothing new");
        assert!(!mark_shown(None, 100.0));
        assert!(mark_shown(Some(10.0), 10.0), "at once");
        assert!(mark_shown(Some(10.0), 10.0 + shown / 2.0), "in the middle");
        assert!(
            mark_shown(Some(10.0), 10.0 + shown - 0.01),
            "just before the end"
        );
        assert!(!mark_shown(Some(10.0), 10.0 + shown), "at the end");
        assert!(!mark_shown(Some(10.0), 10.0 + shown + 0.01), "after it");
        let again = 10.0 + shown - 1.0;
        assert!(
            mark_shown(Some(again), 10.0 + shown + 1.0),
            "a second new item while shown restarts the time"
        );
        assert!(!mark_shown(Some(again), again + shown));
        assert_eq!(MARK_SHOWN, 3.0 * 1.8);
        assert_eq!(mark(&model(&[]), &[]), None, "no items: nothing to show");
    }

    #[test]
    fn the_mark_pulses_again_only_for_an_item_not_there_before() {
        let state = |source, id| model(&[(source, id, Tone::Warning)]).items()[0].state();
        let a = state("dictation", "dictation.paused");
        let b = state("update", "update.available");
        let new = |before: &[&State], now: &[&State]| {
            let owned = |states: &[&State]| states.iter().map(|&s| s.clone()).collect::<Vec<_>>();
            has_new(&owned(before), &owned(now))
        };
        assert!(!new(&[], &[]));
        assert!(new(&[], &[&a]), "the first item");
        assert!(!new(&[&a], &[&a]), "the same item again");
        assert!(!new(&[&a, &b], &[&b]), "one went");
        assert!(!new(&[&a], &[]), "all went");
        assert!(new(&[&a], &[&a, &b]), "one more");
        assert!(new(&[&b], &[&a]), "another in its place");
        let other = state("other", "dictation.paused");
        assert!(new(&[&a], &[&other]), "the same id of another source");
        let failed_again = State {
            count: Some(2),
            ..a.clone()
        };
        assert!(new(&[&a], &[&failed_again]), "another count");
        let newer = State {
            version: Some("1.3.0".into()),
            ..b.clone()
        };
        assert!(new(&[&b], &[&newer]), "another version");
    }

    #[test]
    fn the_mark_keeps_its_pulse_when_its_tone_changes_and_others_do_not() {
        let mark = Source::Activity(MARK);
        let error = attention(Tone::Error, Pulse::Once);
        let warning = attention(Tone::Warning, Pulse::Once);
        let mut clock = PulseClock::default();
        clock.sync(
            &[(mark, error), (A, error)],
            &[(mark, error), (A, error)],
            1.0,
        );
        let lower = [(mark, warning), (A, warning)];
        clock.sync(&lower, &lower, 2.0);
        assert_eq!(
            clock.since(mark, warning, 2.0),
            Some(1.0),
            "the error went: the mark goes on, no new pulse"
        );
        assert_eq!(clock.since(mark, error, 2.0), None);
        assert_eq!(
            clock.since(A, warning, 2.0),
            Some(0.0),
            "an activity starts again"
        );
        clock.sync(&[], &[], 3.0);
        assert_eq!(clock.since(mark, warning, 3.0), None, "gone: forgotten");
        clock.restart(mark);
        clock.sync(&lower, &lower, 4.0);
        assert_eq!(clock.since(mark, warning, 4.0), Some(0.0));
    }

    #[test]
    fn a_restarted_pulse_starts_again_when_next_drawn() {
        let once = attention(Tone::Info, Pulse::Once);
        let mut clock = PulseClock::default();
        clock.sync(&[(A, once), (N, once)], &[(A, once), (N, once)], 1.0);
        clock.restart(A);
        assert_eq!(clock.since(A, once, 9.0), None);
        assert_eq!(clock.since(N, once, 9.0), Some(8.0), "only that source");
        clock.sync(&[(A, once), (N, once)], &[(N, once)], 9.0);
        assert_eq!(clock.since(A, once, 9.0), None, "not drawn yet");
        clock.sync(&[(A, once), (N, once)], &[(A, once), (N, once)], 10.0);
        assert_eq!(clock.since(A, once, 10.0), Some(0.0));
    }
}
