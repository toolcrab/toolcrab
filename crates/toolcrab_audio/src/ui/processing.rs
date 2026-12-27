//! What the mixer says about sound that passes through an equalizer: the state line at the end
//! of an equalizer row, whether the bar under an equalizer button and its words show, how many apps
//! the master shapes, and the room of the line that says why a part of an app's setting is not
//! heard.

use gpui::{Font, WindowTextSystem, px};
use toolcrab_ui::{t, tokens};

use super::logic::{EqShown, ROW_PADDING, ROW_PART_GAP, is_listed};
use crate::service::{AudioApp, EqualizerBlock};

/// What an app plays, as far as equalizers go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppCurve {
    /// The master's curve.
    Follows,
    /// Its own flat curve.
    OwnFlat,
    /// Its own curve, not flat.
    OwnShaped,
    /// Untouched sound: it follows a master that leaves it out.
    LeftOut,
    /// Untouched sound whatever is chosen: every other `AudioApp::equalizer_block`.
    Untouched,
}

impl AppCurve {
    pub fn of(app: &AudioApp) -> Self {
        match app.equalizer_block() {
            Some(EqualizerBlock::LeftOut) => Self::LeftOut,
            Some(EqualizerBlock::Denied | EqualizerBlock::Failed) => Self::Untouched,
            None if app.equalizer_own.is_none() => Self::Follows,
            None if EqShown::of_app(app).on() => Self::OwnShaped,
            None => Self::OwnFlat,
        }
    }
}

/// Whose sound is asked about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Subject {
    Master,
    App(AppCurve),
}

/// The state line of an equalizer row, or of the speakers' panel while the master has no row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Line {
    /// The master is turned off; the line has a button to its setting.
    MasterOff,
    /// The master is on and flat.
    MasterFlat,
    /// The master is on and shapes the sound; `apps` playing apps follow it.
    MasterPlays { apps: usize },
    /// The app plays its own curve.
    OwnCurve,
    /// The app plays the master's curve; the line has a button to the master.
    FollowsMaster,
    /// The master plays, but its curve does not reach the app.
    LeftOut,
}

/// What decides the lines, and the bars under the equalizer buttons with their words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Processing {
    /// This system offers an app equalizer (`Capability::AppEqualizer`).
    pub offered: bool,
    /// `[audio] master_equalizer_on`.
    pub master_on: bool,
    /// The saved master curve is flat.
    pub master_flat: bool,
    /// The playing apps that follow the master (`following`).
    pub apps: usize,
}

impl Processing {
    fn master_plays(self) -> bool {
        self.master_on && !self.master_flat
    }

    /// The sound of `subject` passes through an equalizer now.
    pub fn marks(self, subject: Subject) -> bool {
        self.offered
            && match subject {
                Subject::Master | Subject::App(AppCurve::Follows) => self.master_plays(),
                Subject::App(curve) => curve == AppCurve::OwnShaped,
            }
    }

    /// The line `subject`'s equalizer row (the speakers' panel while the master is off) shows.
    pub fn line(self, subject: Subject) -> Option<Line> {
        let marks = self.marks(subject);
        match subject {
            Subject::Master if marks => Some(Line::MasterPlays { apps: self.apps }),
            Subject::Master => self.offered.then_some(if self.master_on {
                Line::MasterFlat
            } else {
                Line::MasterOff
            }),
            Subject::App(AppCurve::Follows) => marks.then_some(Line::FollowsMaster),
            Subject::App(AppCurve::LeftOut) => {
                (self.offered && self.master_plays()).then_some(Line::LeftOut)
            }
            Subject::App(_) => marks.then_some(Line::OwnCurve),
        }
    }
}

impl Line {
    /// The line's text.
    pub fn text(self) -> String {
        match self {
            Self::MasterOff => t!("audio.processing.master_off"),
            Self::MasterFlat => t!("audio.processing.master_flat"),
            Self::MasterPlays { .. } => t!("audio.processing.master_plays"),
            Self::OwnCurve => t!("audio.processing.own_curve"),
            Self::FollowsMaster => t!("audio.processing.follows_master"),
            Self::LeftOut => t!("audio.processing.left_out"),
        }
    }

    /// The tooltip of the info mark beside the line: what the master costs on this system, as
    /// under its setting, and how many apps play through it now. `None`: no info mark.
    pub fn info(self) -> Option<String> {
        let costs = || t!("settings.audio.master_equalizer_on_description");
        match self {
            Self::MasterFlat | Self::MasterPlays { apps: 0 } => Some(costs()),
            Self::MasterPlays { apps } => Some(format!(
                "{}\n{}",
                costs(),
                t!("audio.processing.apps_now", apps = apps)
            )),
            Self::MasterOff | Self::OwnCurve | Self::FollowsMaster | Self::LeftOut => None,
        }
    }
}

/// How many of the mixer's `apps` play and follow the master.
pub fn following(apps: &[AudioApp]) -> usize {
    apps.iter()
        .filter(|app| is_listed(app) && app.playing)
        .filter(|app| AppCurve::of(app) == AppCurve::Follows)
        .count()
}

/// One text line of the state line, and its whole height: always two, so a longer translation
/// or a narrow popover moves nothing.
pub const LINE_TEXT_HEIGHT: f32 = 16.0;
pub const LINE_HEIGHT: f32 = 2.0 * LINE_TEXT_HEIGHT;

/// The height the state line adds to its equalizer row, with the gap above it.
pub fn line_space(line: Option<Line>) -> f32 {
    line.map_or(0.0, |_| LINE_HEIGHT + ROW_PART_GAP)
}

/// The side of the warning icon before a problem's text, one text line high.
pub const PROBLEM_ICON: f32 = LINE_TEXT_HEIGHT;

/// The height of the problem `text` in an equalizer row `width` points wide: every line of it,
/// wrapped in `font` beside its icon.
pub fn problem_height(text: &str, font: Font, width: f32, text_system: &WindowTextSystem) -> f32 {
    let room = width - 2.0 * ROW_PADDING - PROBLEM_ICON - ROW_PART_GAP;
    let size = px(tokens::TEXT_SMALL);
    let lines = match toolcrab_ui::wrapped_lines_in(text, font, size, room, text_system) {
        // It cannot be shaped: nothing of it shows then.
        usize::MAX => 1,
        lines => lines.max(1),
    };
    lines as f32 * LINE_TEXT_HEIGHT
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::points::tests::points;
    use crate::service::{Denial, EqChoice, EqPoints, EqSetting, Lost, ReplayProblem};
    use toolcrab_platform::equalizer::{BANDS, EqPreset};
    use toolcrab_platform::{AppId, BoostProblem, Pid, TapError};

    const CURVES: [AppCurve; 5] = [
        AppCurve::Follows,
        AppCurve::OwnFlat,
        AppCurve::OwnShaped,
        AppCurve::LeftOut,
        AppCurve::Untouched,
    ];

    #[test]
    fn every_combination_gives_its_line_and_its_mark() {
        let one_band = {
            let mut curve = [0; BANDS];
            curve[BANDS - 1] = -1;
            curve
        };
        let flat = EqSetting::default();
        let masters = [
            (flat, true),
            (flat.with_curve([0; BANDS]), true),
            (flat.with_curve(one_band).with_choice(EqPreset::Flat), true),
            (flat.with_choice(EqPreset::Rock), false),
            (flat.with_curve(one_band), false),
            (flat.with_curve(one_band).with_points(points(&[])), true),
            (flat.with_points(points(&[(100.0, 0.0)])), true),
            (flat.with_points(points(&[(100.0, 0.25)])), false),
            (
                flat.with_points(points(&[(100.0, 3.0)]))
                    .with_choice(EqPreset::Flat),
                true,
            ),
        ];
        for offered in [true, false] {
            for master_on in [true, false] {
                for (master, is_flat) in masters {
                    for apps in [0, 1, 7] {
                        let processing = Processing {
                            offered,
                            master_on,
                            master_flat: master.curve().is_flat(),
                            apps,
                        };
                        let at = format!("{processing:?}");
                        assert_eq!(processing.master_flat, is_flat, "{at}");
                        let plays = offered && master_on && !is_flat;
                        let master_line = match (offered, master_on, is_flat) {
                            (false, _, _) => None,
                            (true, false, _) => Some(Line::MasterOff),
                            (true, true, true) => Some(Line::MasterFlat),
                            (true, true, false) => Some(Line::MasterPlays { apps }),
                        };
                        assert_eq!(processing.line(Subject::Master), master_line, "{at}");
                        assert_eq!(processing.marks(Subject::Master), plays, "{at}");
                        for curve in CURVES {
                            let line = match curve {
                                AppCurve::Follows if plays => Some(Line::FollowsMaster),
                                AppCurve::OwnShaped if offered => Some(Line::OwnCurve),
                                AppCurve::LeftOut if plays => Some(Line::LeftOut),
                                _ => None,
                            };
                            let subject = Subject::App(curve);
                            assert_eq!(processing.line(subject), line, "{at}, {curve:?}");
                            let shaped = line.is_some() && curve != AppCurve::LeftOut;
                            assert_eq!(processing.marks(subject), shaped, "{at}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn each_line_says_its_own_words() {
        for (line, words) in [
            (Line::MasterOff, "The master equalizer is off."),
            (Line::MasterFlat, "The master equalizer is flat."),
            (Line::MasterPlays { apps: 1 }, "Apps without their own"),
            (Line::OwnCurve, "its own equalizer"),
            (Line::FollowsMaster, "plays through the master equalizer"),
            (Line::LeftOut, "does not change this app"),
        ] {
            assert!(line.text().contains(words), "{line:?}: {}", line.text());
        }
        assert_eq!(Line::MasterOff.info(), None, "nothing plays through it");
    }

    fn app(name: &str, own: Option<EqChoice>, bands: [i8; BANDS]) -> AudioApp {
        AudioApp {
            name: name.into(),
            app_id: Some(AppId::parse(&format!("com.example.{name}"))),
            pid: Pid(100),
            playing: true,
            audible: None,
            volume: 100,
            muted: false,
            balance: 0,
            equalizer: own.unwrap_or_default(),
            equalizer_own: own,
            equalizer_bands: bands,
            equalizer_points: EqPoints::default(),
            controllable: true,
            denial: None,
            reason: None,
            tap_error: None,
            boost_problem: None,
            has_owner: true,
            master_left_out: false,
            output: None,
            playback: None,
        }
    }

    #[test]
    fn the_count_is_the_playing_followers_only() {
        let rock = EqSetting::default().with_choice(EqPreset::Rock).bands();
        let follower = app("Follower", None, rock);
        assert_eq!(AppCurve::of(&follower), AppCurve::Follows);
        assert_eq!(following(&[]), 0);
        assert_eq!(following(std::slice::from_ref(&follower)), 1);

        let own = app("Own", Some(EqPreset::Rock.into()), rock);
        assert_eq!(AppCurve::of(&own), AppCurve::OwnShaped);
        let own_flat = app("OwnFlat", Some(EqPreset::Flat.into()), [0; BANDS]);
        assert_eq!(AppCurve::of(&own_flat), AppCurve::OwnFlat);
        let zeros = app("Zeros", Some(EqChoice::Custom), [0; BANDS]);
        assert_eq!(AppCurve::of(&zeros), AppCurve::OwnFlat);
        let no_points = app("NoPoints", Some(EqChoice::Points), [0; BANDS]);
        assert_eq!(AppCurve::of(&no_points), AppCurve::OwnFlat);
        let mut own_points = no_points.clone();
        own_points.equalizer_points = points(&[(100.0, 3.0)]);
        assert_eq!(AppCurve::of(&own_points), AppCurve::OwnShaped);
        let mut follows_points = follower.clone();
        follows_points.equalizer_points = own_points.equalizer_points;
        assert_eq!(AppCurve::of(&follows_points), AppCurve::Follows);
        let mut denied = follower.clone();
        (denied.controllable, denied.denial) = (false, Some(Denial::CallApp));
        assert_eq!(AppCurve::of(&denied), AppCurve::Untouched);
        let mut failed = own.clone();
        failed.tap_error = Some(TapError::Refused {
            step: "create the tap",
            status: 1,
        });
        assert_eq!(AppCurve::of(&failed), AppCurve::Untouched);
        let mut left_out = follower.clone();
        left_out.master_left_out = true;
        assert_eq!(AppCurve::of(&left_out), AppCurve::LeftOut);
        let mut failed_too = left_out.clone();
        failed_too.tap_error = Some(TapError::ProcessesGone);
        assert_eq!(AppCurve::of(&failed_too), AppCurve::Untouched);
        assert_eq!(following(std::slice::from_ref(&left_out)), 0);
        let mut own_since = own.clone();
        own_since.master_left_out = true;
        assert_eq!(
            AppCurve::of(&own_since),
            AppCurve::OwnShaped,
            "only a follower is left out by the master"
        );
        let mut silent = follower.clone();
        silent.playing = false;
        let mut daemon = follower.clone();
        daemon.has_owner = false;
        assert_eq!(
            following(&[
                follower.clone(),
                own,
                own_flat,
                zeros,
                denied,
                failed,
                left_out,
                own_since,
                silent,
                daemon,
                no_points,
                own_points,
                follows_points,
                follower
            ]),
            3
        );
    }

    #[test]
    fn a_lost_equalizer_is_untouched_sound_and_a_lost_boost_alone_is_not() {
        let rock = EqSetting::default().with_choice(EqPreset::Rock).bands();
        let processing = |apps: &[AudioApp]| Processing {
            offered: true,
            master_on: true,
            master_flat: false,
            apps: following(apps),
        };
        let mut own = app("Own", Some(EqPreset::Rock.into()), rock);
        let mut follower = app("Follower", None, rock);
        for volume in [80, 100, 150] {
            for why in [BoostProblem::Helper, BoostProblem::CaptureFailed] {
                for lost in [None, Some(Lost::Boost), Some(Lost::Equalizer)] {
                    for app in [&mut own, &mut follower] {
                        app.volume = volume;
                        app.boost_problem = lost.map(|lost| ReplayProblem { lost, why });
                    }
                    let at = format!("{volume} %, {lost:?}, {why:?}");
                    let plays = lost != Some(Lost::Equalizer);
                    let state = processing(std::slice::from_ref(&follower));
                    for (app, curve, line) in [
                        (&own, AppCurve::OwnShaped, Line::OwnCurve),
                        (&follower, AppCurve::Follows, Line::FollowsMaster),
                    ] {
                        let shown = if plays { curve } else { AppCurve::Untouched };
                        assert_eq!(AppCurve::of(app), shown, "{at}");
                        let subject = Subject::App(shown);
                        assert_eq!(state.marks(subject), plays, "{at}");
                        assert_eq!(state.line(subject), plays.then_some(line), "{at}");
                    }
                    let apps = usize::from(plays);
                    assert_eq!(
                        state.line(Subject::Master),
                        Some(Line::MasterPlays { apps }),
                        "{at}"
                    );
                }
            }
        }
    }

    #[test]
    fn each_line_says_whose_curve_the_sound_passes_through() {
        for (line, says) in [
            (Line::MasterFlat, "The master equalizer is flat."),
            (
                Line::MasterPlays { apps: 0 },
                "Apps without their own equalizer play through this one.",
            ),
            (
                Line::MasterPlays { apps: 7 },
                "Apps without their own equalizer play through this one.",
            ),
            (Line::OwnCurve, "passes through its own equalizer."),
            (Line::FollowsMaster, "plays through the master equalizer."),
            (
                Line::LeftOut,
                "The master equalizer does not change this app",
            ),
        ] {
            let text = line.text();
            assert!(text.contains(says), "{line:?}: {text}");
        }
    }

    #[test]
    fn the_info_mark_names_the_costs_beside_the_masters_lines_and_counts_only_players() {
        let costs = t!("settings.audio.master_equalizer_on_description");
        assert_eq!(Line::MasterFlat.info(), Some(costs.clone()));
        assert_eq!(Line::MasterPlays { apps: 0 }.info(), Some(costs.clone()));
        for apps in [1, 12] {
            let info = Line::MasterPlays { apps }.info().unwrap();
            assert_eq!(
                info,
                format!("{costs}\nApps playing through it now: {apps}")
            );
        }
        assert_eq!(Line::OwnCurve.info(), None);
        assert_eq!(Line::FollowsMaster.info(), None);
        assert_eq!(Line::LeftOut.info(), None);
    }

    #[test]
    fn the_masters_costs_name_the_apps_it_leaves_alone_and_fit_as_a_tooltip() {
        use toolcrab_ui::i18n::{LANGUAGES, text_in};
        let key = "settings.audio.master_equalizer_on_description";
        for language in LANGUAGES {
            // One fact each; the others' text also has the Windows volume mixer.
            for (os, sentences) in [("macos", 6), ("others", 7)] {
                let text = text_in(language.code, &format!("{key}.{os}"), &[]);
                let ends = text.matches(['.', '。']).count();
                assert_eq!(ends, sentences, "{} {os}: {text}", language.code);
                let lines = toolcrab_ui::tooltip::text(&text).lines().count();
                assert!(lines <= 11, "{} {os}: {lines} lines", language.code);
            }
        }
        let read = |os: &str| text_in("en", &format!("{key}.{os}"), &[]);
        for (os, facts) in [
            (
                "macos",
                [
                    "A short delay is possible.",
                    "Call apps and apps that choose their own output device usually stay as they are.",
                ],
            ),
            (
                "others",
                [
                    "20–40 ms late. It can crackle under heavy load. The Windows volume mixer shows \
                     these apps at about 0 %.",
                    "Call apps usually stay as they are.",
                ],
            ),
        ] {
            for fact in facts.into_iter().chain([
                "every app without its own.",
                "While it is not flat, Toolcrab captures the sound of these apps and plays it again.",
                "can crackle under heavy load.",
                "Off: the curve is kept but not played.",
            ]) {
                assert!(read(os).contains(fact), "{os}: {fact}");
            }
            assert!(!read(os).contains("every playing app"), "{os}");
        }
    }

    #[test]
    fn the_line_adds_its_height_and_gap_only_while_shown() {
        assert_eq!(line_space(None), 0.0);
        for line in [
            Line::MasterFlat,
            Line::MasterPlays { apps: 3 },
            Line::OwnCurve,
            Line::FollowsMaster,
            Line::LeftOut,
        ] {
            assert_eq!(line_space(Some(line)), 32.0 + 4.0, "{line:?}");
        }
    }

    /// The estimated width of `text` in small text: a wide character is one em, a narrow letter
    /// 0.3, another lower-case one 0.56, the rest 0.68.
    fn width(text: &str) -> f32 {
        let em = |c: char| match c {
            '\u{3000}'.. => 1.0,
            _ if " .,'’ijlftr".contains(c) => 0.3,
            _ if c.is_lowercase() => 0.56,
            _ => 0.68,
        };
        text.chars().map(em).sum::<f32>() * toolcrab_ui::tokens::TEXT_SMALL
    }

    #[test]
    fn every_translation_fits_two_lines_in_the_narrowest_popover() {
        use toolcrab_ui::i18n::{LANGUAGES, text_in};
        use toolcrab_ui::tokens;
        let narrowest = toolcrab_platform::sizes::MACOS_PANEL_WIDTH
            - 2.0 * toolcrab_ui::tokens::PANEL_PADDING
            - 2.0 * super::super::logic::ROW_PADDING;
        // Only the strips' panel shows that the master is off, and the popover has no strips.
        let strips =
            (tokens::WINDOW_MIN_WIDTH - tokens::WINDOW_SIDEBAR - 2.0 * tokens::WINDOW_PADDING)
                .min(436.0)
                - 2.0 * super::super::logic::ROW_PADDING;
        for language in LANGUAGES {
            let read = |key: &str| text_in(language.code, &format!("audio.processing.{key}"), &[]);
            let icon = 16.0 + ROW_PART_GAP;
            let button = |key| width(&read(key)) * 12.0 / 11.0 + 18.0 + ROW_PART_GAP;
            for (key, beside) in [
                ("master_flat", icon),
                ("master_plays", icon),
                ("own_curve", 0.0),
                ("left_out", 0.0),
                ("follows_master", button("open_master")),
                ("master_off", button("open_settings")),
            ] {
                let text = read(key);
                let longest_word = text.split(' ').map(width).fold(0.0, f32::max);
                let width_of_line = if key == "master_off" {
                    strips
                } else {
                    narrowest
                };
                let room = width_of_line - beside;
                // A line may end short by the word that did not fit.
                assert!(
                    width(&text) <= 2.0 * room - longest_word.min(room * 0.3),
                    "{}: {key}: {} in {room}: {text}",
                    language.code,
                    width(&text)
                );
            }
        }
    }
}
