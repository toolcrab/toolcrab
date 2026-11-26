//! The dictation section's rules, without GPUI: the setup steps still open, the main button,
//! the hint under it, the rows of the list with their texts, and the section's height.

use std::time::Duration;

use toolcrab_platform::Permission;
use toolcrab_ui::calendar::{self, Day};
use toolcrab_ui::{Presentation, t, tokens};

use super::panel::{Phase, elapsed_text};
use crate::service::{Delivery, Dictation, MicProblem, ModelState, State};

/// The list shows at most this many dictations, the newest.
pub const MAX_ROWS: usize = 200;
/// A row keeps at most this many characters of its text; it shows two lines of them.
const PREVIEW_CHARS: usize = 240;

/// One thing a dictation needs, as the setup block shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// The speech model, done once downloaded.
    Model { done: bool },
    /// The microphone permission; `can_request` while the system can still ask for it.
    Microphone { done: bool, can_request: bool },
    /// The permission to send the paste keys, while a finished dictation is to be pasted;
    /// optional (without it the text is only copied) but kept in view while missing.
    Paste { done: bool },
    /// The global hotkey; optional. `key` is the one set, if any.
    Hotkey { key: Option<String> },
}

impl Step {
    pub fn done(&self) -> bool {
        match self {
            Self::Model { done } | Self::Microphone { done, .. } | Self::Paste { done } => *done,
            Self::Hotkey { key } => key.is_some(),
        }
    }

    /// A dictation cannot start while this step is open.
    pub fn required(&self) -> bool {
        matches!(self, Self::Model { .. } | Self::Microphone { .. })
    }

    /// While open, it keeps the setup block shown.
    pub fn keeps_open(&self) -> bool {
        !matches!(self, Self::Hotkey { .. })
    }
}

/// The paste permission the setup asks about: `access` while a finished dictation is to be
/// pasted (`copy` and `auto_paste` on where the session offers pasting), else `NotNeeded`.
pub fn paste_need(copy: bool, auto_paste: bool, offered: bool, access: Permission) -> Permission {
    if delivery(copy, auto_paste, offered) == Delivery::CopyAndPaste {
        access
    } else {
        Permission::NotNeeded
    }
}

/// The steps the setup block shows for `model`, the microphone permission `mic`, the paste
/// permission `paste` (from `paste_need`) and the `hotkey` set (a blank one counts as none),
/// where the session offers global hotkeys (`has_hotkeys`); none once every step that
/// `keeps_open` is done. A step the system has no use for (a permission where none is asked,
/// the hotkey without global hotkeys) is never shown.
pub fn setup(
    model: &ModelState,
    mic: Permission,
    paste: Permission,
    hotkey: Option<&str>,
    has_hotkeys: bool,
) -> Vec<Step> {
    let microphone = match mic {
        Permission::NotNeeded => None,
        Permission::Granted => Some(Step::Microphone {
            done: true,
            can_request: false,
        }),
        Permission::Missing { can_request } => Some(Step::Microphone {
            done: false,
            can_request,
        }),
    };
    let paste = match paste {
        Permission::NotNeeded => None,
        Permission::Granted => Some(Step::Paste { done: true }),
        Permission::Missing { .. } => Some(Step::Paste { done: false }),
    };
    let hotkey = has_hotkeys.then(|| Step::Hotkey {
        key: hotkey
            .map(str::trim)
            .filter(|key| !key.is_empty())
            .map(str::to_string),
    });
    let steps: Vec<Step> = [
        Some(Step::Model {
            done: *model == ModelState::Ready,
        }),
        microphone,
        paste,
        hotkey,
    ]
    .into_iter()
    .flatten()
    .collect();
    if steps.iter().all(|step| !step.keeps_open() || step.done()) {
        Vec::new()
    } else {
        steps
    }
}

/// Why the main button cannot start a dictation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Blocker {
    Model,
    Microphone,
    /// The service does not run (yet).
    NotRunning,
}

/// What the main button is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MainButton {
    /// Starts a dictation; disabled while `blocked`.
    Dictate {
        blocked: Option<Blocker>,
    },
    Stop,
    /// Disabled while a dictation of this session awaits its text.
    Transcribing,
}

/// The main button in `phase`, with the service `running` and the open setup `steps`.
pub fn main_button(phase: Phase, running: bool, steps: &[Step]) -> MainButton {
    match phase {
        Phase::Recording => MainButton::Stop,
        Phase::Transcribing => MainButton::Transcribing,
        Phase::Idle if !running => MainButton::Dictate {
            blocked: Some(Blocker::NotRunning),
        },
        Phase::Idle => MainButton::Dictate {
            blocked: steps
                .iter()
                .find(|step| step.required() && !step.done())
                .map(|step| match step {
                    Step::Microphone { .. } => Blocker::Microphone,
                    _ => Blocker::Model,
                }),
        },
    }
}

/// Whether a start or stop from the section shown in `presentation` closes that surface first:
/// the popover and the island do, the main window stays open.
pub fn closes_surface(presentation: Presentation) -> bool {
    presentation != Presentation::Window
}

/// What the quick-strip button is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickButton {
    /// Starts a dictation.
    Dictate,
    /// Stops the recording; shown active in the danger colour.
    Stop,
    /// Disabled while a dictation of this session awaits its text.
    Transcribing,
    /// A required step of the setup is open: marked, and a click opens the section.
    Setup,
}

/// The quick-strip button in `phase` with the open setup `steps`.
pub fn quick_button(phase: Phase, steps: &[Step]) -> QuickButton {
    match phase {
        Phase::Recording => QuickButton::Stop,
        Phase::Transcribing => QuickButton::Transcribing,
        Phase::Idle if steps.iter().any(|step| step.required() && !step.done()) => {
            QuickButton::Setup
        }
        Phase::Idle => QuickButton::Dictate,
    }
}

/// The quick-strip button's tooltip; `key` is the hotkey to name, if any.
pub fn quick_tooltip(button: QuickButton, key: Option<&str>) -> String {
    match (button, key) {
        (QuickButton::Dictate, None) => t!("dictation.section.dictate"),
        (QuickButton::Dictate, Some(key)) => t!("dictation.quick.dictate_key", key = key),
        (QuickButton::Stop, _) => t!("dictation.quick.stop"),
        (QuickButton::Transcribing, _) => t!("dictation.panel.transcribing"),
        (QuickButton::Setup, _) => t!("dictation.quick.setup"),
    }
}

/// The line that says why the button is disabled.
pub fn blocker_text(blocker: Blocker) -> String {
    match blocker {
        Blocker::Model => t!("dictation.section.needs_model"),
        Blocker::Microphone => t!("dictation.section.needs_microphone"),
        Blocker::NotRunning => t!("dictation.section.not_running"),
    }
}

/// What a dictation finished now does with its text, from the `[dictation]` switches and
/// whether the session can send the paste keys at all (`paste_offered`).
pub fn delivery(copy: bool, auto_paste: bool, paste_offered: bool) -> Delivery {
    match (copy, auto_paste && paste_offered) {
        (false, _) => Delivery::Nothing,
        (true, false) => Delivery::Copy,
        (true, true) => Delivery::CopyAndPaste,
    }
}

/// The hint under the button: how to dictate and where the text goes. A dictation started in
/// the main window is never pasted (Toolcrab is in front), so there it is at most copied;
/// `key` is the hotkey to name, if any.
pub fn hint(in_window: bool, delivery: Delivery, key: Option<&str>) -> String {
    let delivery = match delivery {
        Delivery::CopyAndPaste if in_window => Delivery::Copy,
        other => other,
    };
    match (delivery, key) {
        (Delivery::CopyAndPaste, None) => t!("dictation.section.hint_paste"),
        (Delivery::CopyAndPaste, Some(key)) => t!("dictation.section.hint_paste_key", key = key),
        (Delivery::Copy, None) => t!("dictation.section.hint_copy"),
        (Delivery::Copy, Some(key)) => t!("dictation.section.hint_copy_key", key = key),
        (Delivery::Nothing, None) => t!("dictation.section.hint_save"),
        (Delivery::Nothing, Some(key)) => t!("dictation.section.hint_save_key", key = key),
    }
}

/// What the microphone's last problem says.
pub fn mic_problem_text(problem: &MicProblem) -> String {
    match problem {
        MicProblem::Silent => t!("dictation.section.mic_silent"),
        MicProblem::NoDevice => t!("dictation.section.mic_no_device"),
        MicProblem::Failed(why) => t!("dictation.section.mic_failed", reason = why),
        MicProblem::DiskFull => t!("dictation.section.mic_disk_full"),
    }
}

/// What a row of the list needs of a dictation, kept by the model between changes.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub id: String,
    /// Unix ms.
    pub started_at: u64,
    pub duration_ms: u64,
    pub state: State,
    /// Pending until the speech model is there.
    pub waiting: bool,
    /// The text on one line, at most `PREVIEW_CHARS` characters (cut with "…").
    pub preview: String,
    pub error: Option<String>,
}

/// The text on one line: runs of white space as one space, cut after `PREVIEW_CHARS`
/// characters.
fn preview(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= PREVIEW_CHARS {
        return line;
    }
    let mut cut: String = line.chars().take(PREVIEW_CHARS).collect();
    cut.truncate(cut.trim_end().len());
    cut.push('…');
    cut
}

/// The rows of `dictations` (newest first): at most `MAX_ROWS`, without the one that records
/// (the button shows it).
pub fn items(dictations: &[Dictation]) -> Vec<Item> {
    dictations
        .iter()
        .filter(|d| d.state != State::Recording)
        .take(MAX_ROWS)
        .map(|d| Item {
            id: d.id.clone(),
            started_at: d.started_at,
            duration_ms: d.duration_ms,
            state: d.state,
            waiting: d.waiting.is_some(),
            preview: preview(&d.text),
            error: d.error.clone(),
        })
        .collect()
}

/// What a row says besides its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Done,
    /// Done without words.
    Empty,
    Transcribing,
    WaitingForModel,
    /// With its reason.
    Failed(String),
}

/// One row as drawn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowView {
    /// Its text; empty when it has none (yet).
    pub text: String,
    /// The start's local time and the length: `14:05 · 0:12`.
    pub meta: String,
    pub status: Status,
    pub can_copy: bool,
    pub can_retry: bool,
}

/// The row of `item`, `offset` seconds east of UTC.
pub fn row_view(item: &Item, offset: i32) -> RowView {
    let status = match item.state {
        State::Done if item.preview.is_empty() => Status::Empty,
        State::Done => Status::Done,
        State::Failed => Status::Failed(
            item.error
                .clone()
                .filter(|why| !why.trim().is_empty())
                .unwrap_or_else(|| t!("dictation.notice.failed")),
        ),
        State::Pending if item.waiting => Status::WaitingForModel,
        State::Pending | State::Transcribing | State::Recording => Status::Transcribing,
    };
    RowView {
        text: item.preview.clone(),
        meta: format!(
            "{} · {}",
            calendar::clock_time(item.started_at, offset),
            elapsed_text(Duration::from_millis(item.duration_ms))
        ),
        can_copy: !item.preview.is_empty(),
        can_retry: item.state == State::Failed,
        status,
    }
}

/// The status line of a row that is not simply done.
pub fn status_text(status: &Status) -> Option<String> {
    match status {
        Status::Done => None,
        Status::Empty => Some(t!("dictation.notice.empty")),
        Status::Transcribing => Some(t!("dictation.panel.transcribing")),
        Status::WaitingForModel => Some(t!("dictation.section.waiting_model")),
        Status::Failed(why) => Some(why.clone()),
    }
}

/// A day header's text.
pub fn day_text(day: Day) -> String {
    match day {
        Day::Today => t!("dictation.section.today"),
        Day::Yesterday => t!("dictation.section.yesterday"),
        Day::Date { year, month, day } => calendar::date_text(year, month, day),
    }
}

/// The main button and the space under it.
pub const BUTTON_HEIGHT: f32 = 36.0;
/// A line of small text (the hint, a reason, a header).
pub const LINE_HEIGHT: f32 = 16.0;
/// A setup step: its title and its line; the model's step has a second row for its state.
pub const STEP_HEIGHT: f32 = 40.0;
pub const MODEL_STATE_HEIGHT: f32 = 28.0;
/// A row of the list: two lines of text and the time line, with padding.
pub const ROW_HEIGHT: f32 = 62.0;
/// A day header.
pub const DAY_HEIGHT: f32 = 22.0;
/// The list is sized for this many rows; more scroll.
const VISIBLE_ROWS: usize = 5;

/// The height the section wants with `steps` open setup steps, `notes` lines of reasons under
/// the button, and `rows` dictations in `days` day runs (the visible part).
pub fn section_height(steps: &[Step], notes: usize, rows: usize, days: usize) -> f32 {
    let setup = if steps.is_empty() {
        0.0
    } else {
        let model = steps
            .iter()
            .any(|step| matches!(step, Step::Model { done: false }));
        LINE_HEIGHT
            + steps.len() as f32 * STEP_HEIGHT
            + if model { MODEL_STATE_HEIGHT } else { 0.0 }
            + tokens::GAP
    };
    let top = BUTTON_HEIGHT + tokens::GAP + 2.0 * LINE_HEIGHT + notes as f32 * 2.0 * LINE_HEIGHT;
    let list = match rows {
        0 => tokens::EMPTY_STATE_HEIGHT,
        rows => {
            let shown = rows.min(VISIBLE_ROWS);
            shown as f32 * (ROW_HEIGHT + tokens::ROW_GAP) + days.min(shown) as f32 * DAY_HEIGHT
        }
    };
    setup + top + tokens::GAP + list
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::{Waiting, dictation};

    const MISSING: ModelState = ModelState::Missing;
    const READY: ModelState = ModelState::Ready;
    const ASK: Permission = Permission::Missing { can_request: true };
    const BLOCKED: Permission = Permission::Missing { can_request: false };

    fn model(done: bool) -> Step {
        Step::Model { done }
    }

    fn mic(done: bool, can_request: bool) -> Step {
        Step::Microphone { done, can_request }
    }

    fn hotkey(key: Option<&str>) -> Step {
        Step::Hotkey {
            key: key.map(str::to_string),
        }
    }

    #[test]
    fn a_model_that_is_not_downloaded_keeps_the_setup_open_in_every_state() {
        let downloading = ModelState::Downloading {
            done: 10,
            total: 100,
        };
        let failed = ModelState::Failed("offline".into());
        for state in [&MISSING, &downloading, &failed] {
            assert_eq!(
                setup(
                    state,
                    Permission::NotNeeded,
                    Permission::NotNeeded,
                    None,
                    false
                ),
                [model(false)],
                "{state:?}"
            );
        }
        assert!(
            setup(
                &READY,
                Permission::NotNeeded,
                Permission::NotNeeded,
                None,
                false
            )
            .is_empty()
        );
    }

    #[test]
    fn the_microphone_step_shows_only_where_the_system_asks() {
        assert_eq!(
            setup(
                &MISSING,
                Permission::NotNeeded,
                Permission::NotNeeded,
                None,
                false
            ),
            [model(false)],
            "no permission to show"
        );
        assert_eq!(
            setup(
                &MISSING,
                Permission::Granted,
                Permission::NotNeeded,
                None,
                false
            ),
            [model(false), mic(true, false)],
            "granted: done, shown beside the open model"
        );
        assert_eq!(
            setup(&READY, ASK, Permission::NotNeeded, None, false),
            [model(true), mic(false, true)]
        );
        assert_eq!(
            setup(&READY, BLOCKED, Permission::NotNeeded, None, false),
            [model(true), mic(false, false)]
        );
        assert!(
            setup(
                &READY,
                Permission::Granted,
                Permission::NotNeeded,
                None,
                false
            )
            .is_empty()
        );
    }

    #[test]
    fn the_hotkey_is_optional_and_hidden_without_global_hotkeys() {
        assert_eq!(
            setup(
                &MISSING,
                Permission::NotNeeded,
                Permission::NotNeeded,
                None,
                true
            ),
            [model(false), hotkey(None)]
        );
        assert_eq!(
            setup(
                &MISSING,
                Permission::NotNeeded,
                Permission::NotNeeded,
                Some("  "),
                true
            ),
            [model(false), hotkey(None)],
            "a blank key is none"
        );
        assert_eq!(
            setup(
                &MISSING,
                Permission::NotNeeded,
                Permission::NotNeeded,
                Some(" cmd-shift-d "),
                true
            ),
            [model(false), hotkey(Some("cmd-shift-d"))]
        );
        assert_eq!(
            setup(
                &MISSING,
                Permission::NotNeeded,
                Permission::NotNeeded,
                Some("cmd-shift-d"),
                false
            ),
            [model(false)],
            "no capability: never mentioned"
        );
        assert!(
            setup(
                &READY,
                Permission::Granted,
                Permission::NotNeeded,
                None,
                true
            )
            .is_empty(),
            "an unset hotkey alone keeps nothing open"
        );
        assert_eq!(
            setup(&READY, ASK, Permission::NotNeeded, Some("f5"), true),
            [model(true), mic(false, true), hotkey(Some("f5"))],
            "everything, in order"
        );
    }

    #[test]
    fn the_paste_step_shows_only_while_a_paste_is_wanted_and_the_system_asks() {
        const OFF: Permission = Permission::NotNeeded;
        let paste = |done| Step::Paste { done };
        assert_eq!(paste_need(true, true, true, ASK), ASK, "pasting is wanted");
        assert_eq!(
            paste_need(true, true, true, Permission::Granted),
            Permission::Granted
        );
        assert_eq!(paste_need(true, false, true, ASK), OFF, "auto paste off");
        assert_eq!(
            paste_need(false, true, true, ASK),
            OFF,
            "copy off: nothing pasted"
        );
        assert_eq!(
            paste_need(true, true, false, ASK),
            OFF,
            "the session cannot paste"
        );
        assert_eq!(
            paste_need(true, true, true, OFF),
            OFF,
            "no permission asked (Windows)"
        );

        assert_eq!(
            setup(&READY, Permission::Granted, ASK, None, false),
            [model(true), mic(true, false), paste(false)],
            "missing access alone keeps the setup open"
        );
        assert_eq!(
            setup(&READY, Permission::NotNeeded, ASK, Some("f5"), true),
            [model(true), paste(false), hotkey(Some("f5"))]
        );
        assert!(setup(&READY, Permission::Granted, Permission::Granted, None, true).is_empty());
        assert!(setup(&READY, Permission::Granted, OFF, None, false).is_empty());
        assert_eq!(
            setup(&MISSING, ASK, Permission::Granted, None, true),
            [model(false), mic(false, true), paste(true), hotkey(None)],
            "granted: done, beside the open steps, in order"
        );
        assert!(!paste(false).required() && paste(false).keeps_open());
        assert!(!hotkey(None).keeps_open());
        assert_eq!(
            main_button(Phase::Idle, true, &[model(true), paste(false)]),
            MainButton::Dictate { blocked: None },
            "a dictation without access is only copied, never blocked"
        );
        assert_eq!(
            quick_button(Phase::Idle, &[model(true), paste(false)]),
            QuickButton::Dictate
        );
    }

    #[test]
    fn a_panel_closes_before_the_toggle_and_the_main_window_stays() {
        assert!(closes_surface(Presentation::Popover));
        assert!(closes_surface(Presentation::Island));
        assert!(!closes_surface(Presentation::Window));
    }

    #[test]
    fn steps_know_whether_they_are_done_and_required() {
        assert!(model(true).done() && model(true).required());
        assert!(!mic(false, true).done() && mic(false, true).required());
        assert!(!hotkey(None).done() && !hotkey(None).required());
        assert!(hotkey(Some("f5")).done());
    }

    #[test]
    fn the_button_starts_only_when_ready_and_says_what_is_missing_first() {
        assert_eq!(
            main_button(Phase::Idle, true, &[]),
            MainButton::Dictate { blocked: None },
            "ready"
        );
        assert_eq!(
            main_button(Phase::Idle, true, &[model(false), mic(false, true)]),
            MainButton::Dictate {
                blocked: Some(Blocker::Model)
            }
        );
        assert_eq!(
            main_button(Phase::Idle, true, &[model(true), mic(false, false)]),
            MainButton::Dictate {
                blocked: Some(Blocker::Microphone)
            }
        );
        assert_eq!(
            main_button(
                Phase::Idle,
                true,
                &[model(true), mic(true, false), hotkey(None)]
            ),
            MainButton::Dictate { blocked: None },
            "only the optional step open"
        );
        assert_eq!(
            main_button(Phase::Idle, false, &[]),
            MainButton::Dictate {
                blocked: Some(Blocker::NotRunning)
            }
        );
        assert_eq!(
            blocker_text(Blocker::Model),
            "Download the speech model first."
        );
        assert_eq!(
            blocker_text(Blocker::Microphone),
            "Allow the microphone first."
        );
    }

    #[test]
    fn the_quick_button_follows_the_phase_and_an_open_required_step() {
        assert_eq!(quick_button(Phase::Idle, &[]), QuickButton::Dictate);
        assert_eq!(
            quick_button(Phase::Idle, &[model(true), mic(true, false), hotkey(None)]),
            QuickButton::Dictate,
            "only the optional hotkey open"
        );
        assert_eq!(
            quick_button(Phase::Idle, &[model(false), mic(true, false)]),
            QuickButton::Setup
        );
        assert_eq!(
            quick_button(Phase::Idle, &[model(true), mic(false, true)]),
            QuickButton::Setup
        );
        assert_eq!(
            quick_button(
                Phase::Idle,
                &[model(false), mic(false, false), hotkey(None)]
            ),
            QuickButton::Setup
        );
        for steps in [vec![], vec![model(false)], vec![mic(false, true)]] {
            assert_eq!(
                quick_button(Phase::Recording, &steps),
                QuickButton::Stop,
                "a recording can always be stopped"
            );
            assert_eq!(
                quick_button(Phase::Transcribing, &steps),
                QuickButton::Transcribing
            );
        }
    }

    #[test]
    fn the_quick_tooltip_names_the_hotkey_only_where_it_starts_one() {
        assert_eq!(quick_tooltip(QuickButton::Dictate, None), "Dictate");
        assert_eq!(
            quick_tooltip(QuickButton::Dictate, Some("ctrl+alt+shift+d")),
            "Dictate (ctrl+alt+shift+d)"
        );
        for key in [None, Some("cmd+shift+d")] {
            assert_eq!(quick_tooltip(QuickButton::Stop, key), "Stop dictation");
            assert_eq!(
                quick_tooltip(QuickButton::Transcribing, key),
                "Transcribing…"
            );
            assert_eq!(quick_tooltip(QuickButton::Setup, key), "Set up dictation");
        }
    }

    #[test]
    fn a_recording_can_always_be_stopped_and_transcribing_waits() {
        for steps in [vec![], vec![model(false)], vec![mic(false, false)]] {
            assert_eq!(
                main_button(Phase::Recording, true, &steps),
                MainButton::Stop
            );
            assert_eq!(
                main_button(Phase::Transcribing, true, &steps),
                MainButton::Transcribing
            );
        }
    }

    #[test]
    fn the_hint_names_the_key_and_where_the_text_goes() {
        assert_eq!(
            hint(false, Delivery::CopyAndPaste, Some("cmd-shift-d")),
            "Put the cursor in a text field, press the button or cmd-shift-d, speak, then press \
             it again. The text appears there."
        );
        assert_eq!(
            hint(false, Delivery::CopyAndPaste, None),
            "Put the cursor in a text field, press the button, speak, then press it again. The \
             text appears there."
        );
        assert_eq!(
            hint(true, Delivery::CopyAndPaste, None),
            "Press the button, speak, then press it again. The text is copied and listed below.",
            "the main window never pastes"
        );
        assert_eq!(
            hint(false, Delivery::Copy, Some("f5")),
            "Press the button or f5, speak, then press it again. The text is copied and listed \
             below."
        );
        assert_eq!(
            hint(true, Delivery::Nothing, None),
            "Press the button, speak, then press it again. The text is listed below."
        );
        assert!(hint(false, Delivery::Nothing, Some("f5")).contains("or f5"));
    }

    #[test]
    fn the_hint_and_tooltip_name_the_key_as_the_settings_row_shows_it() {
        let shown = toolcrab_ui::hotkeys::shown_text;
        let twice = shown("opt+opt").unwrap();
        let line = hint(false, Delivery::Copy, Some(&twice));
        assert!(line.contains(&format!("or {twice},")), "{line}");
        assert!(!line.contains("opt+opt"), "{line}");
        assert!(hint(false, Delivery::Copy, shown("f5").as_deref()).contains("or F5,"));
        let chord = shown("ctrl+opt+cmd+d").unwrap();
        assert_ne!(chord, "ctrl+opt+cmd+d");
        assert!(hint(true, Delivery::Nothing, Some(&chord)).contains(&chord));
        assert!(quick_tooltip(QuickButton::Dictate, Some(&chord)).contains(&chord));
        assert_eq!(
            hint(false, Delivery::Copy, shown("").as_deref()),
            hint(false, Delivery::Copy, None),
            "no hotkey names none"
        );
    }

    #[test]
    fn delivery_pastes_only_when_copied_wanted_and_offered() {
        assert_eq!(delivery(false, true, true), Delivery::Nothing);
        assert_eq!(delivery(true, false, true), Delivery::Copy);
        assert_eq!(delivery(true, true, false), Delivery::Copy);
        assert_eq!(delivery(true, true, true), Delivery::CopyAndPaste);
    }

    fn dictation_in(state: State, text: &str) -> Dictation {
        let mut d = dictation::start(&[], "20261126T093000-0001".into(), 0, None).unwrap();
        d.state = state;
        d.text = text.into();
        d.started_at = 1_795_685_400_000; // 2026-11-26 09:30:00 UTC
        d.duration_ms = 12_500;
        d
    }

    fn view(d: Dictation) -> RowView {
        row_view(&items(&[d])[0], 2 * 3600)
    }

    #[test]
    fn a_done_row_shows_its_text_and_local_time_and_can_be_copied() {
        assert_eq!(
            view(dictation_in(State::Done, "Hello there.")),
            RowView {
                text: "Hello there.".into(),
                meta: "11:30 · 0:12".into(),
                status: Status::Done,
                can_copy: true,
                can_retry: false,
            }
        );
        let empty = view(dictation_in(State::Done, "  \n "));
        assert_eq!(
            (empty.text.as_str(), &empty.status, empty.can_copy),
            ("", &Status::Empty, false),
            "nothing heard: nothing to copy"
        );
        assert_eq!(status_text(&empty.status).as_deref(), Some("Nothing heard"));
        assert_eq!(status_text(&Status::Done), None);
    }

    #[test]
    fn every_state_reads_as_its_status() {
        let mut waiting = dictation_in(State::Pending, "");
        waiting.waiting = Some(Waiting::NoModel);
        assert_eq!(view(waiting).status, Status::WaitingForModel);
        let mut downloading = dictation_in(State::Pending, "");
        downloading.waiting = Some(Waiting::Downloading);
        assert_eq!(view(downloading).status, Status::WaitingForModel);
        assert_eq!(
            view(dictation_in(State::Pending, "")).status,
            Status::Transcribing
        );
        let partial = view(dictation_in(State::Transcribing, "So far"));
        assert_eq!(
            (partial.status, partial.text.as_str(), partial.can_copy),
            (Status::Transcribing, "So far", true)
        );
        assert_eq!(
            status_text(&Status::WaitingForModel).as_deref(),
            Some("Waiting for the speech model")
        );
        assert_eq!(
            status_text(&Status::Transcribing).as_deref(),
            Some("Transcribing…")
        );
    }

    #[test]
    fn a_failed_row_shows_its_error_and_can_be_retried() {
        let mut failed = dictation_in(State::Failed, "");
        failed.error = Some("the model file is broken".into());
        let row = view(failed);
        assert_eq!(
            row.status,
            Status::Failed("the model file is broken".into())
        );
        assert!(row.can_retry && !row.can_copy);
        let mut silent = dictation_in(State::Failed, "Half a sentence");
        silent.error = Some(" ".into());
        let row = view(silent);
        assert_eq!(row.status, Status::Failed("Dictation failed".into()));
        assert!(
            row.can_retry && row.can_copy,
            "the part decoded can be copied"
        );
    }

    #[test]
    fn the_recording_is_not_a_row_and_the_list_keeps_the_newest_two_hundred() {
        assert!(items(&[dictation_in(State::Recording, "")]).is_empty());
        let many: Vec<Dictation> = (0..MAX_ROWS + 5)
            .map(|n| {
                let mut d = dictation_in(State::Done, &format!("number {n}"));
                d.id = format!("id-{n}");
                d
            })
            .collect();
        let rows = items(&many);
        assert_eq!(rows.len(), MAX_ROWS);
        assert_eq!(rows[0].id, "id-0", "newest first, as given");
        assert_eq!(rows[MAX_ROWS - 1].id, format!("id-{}", MAX_ROWS - 1));
        assert!(items(&many[..1]).len() == 1 && items(&[]).is_empty());
    }

    #[test]
    fn a_long_or_multi_line_text_becomes_one_short_line() {
        assert_eq!(preview("one\n\ntwo\tthree  "), "one two three");
        assert_eq!(preview(""), "");
        let long = "word ".repeat(100);
        let cut = preview(&long);
        assert!(cut.ends_with("word word…"), "{cut}");
        assert_eq!(
            cut.chars().count(),
            PREVIEW_CHARS,
            "cut at a space: the space goes"
        );
        let unbroken = "x".repeat(PREVIEW_CHARS * 3);
        assert_eq!(preview(&unbroken).chars().count(), PREVIEW_CHARS + 1);
        let exact = "a".repeat(PREVIEW_CHARS);
        assert_eq!(preview(&exact), exact, "exactly the most: not cut");
        let one_more = "a".repeat(PREVIEW_CHARS + 1);
        assert_eq!(preview(&one_more).chars().count(), PREVIEW_CHARS + 1);
        let ukrainian = "Привіт, світе! ".repeat(40);
        let cut = preview(&ukrainian);
        assert_eq!(
            cut.chars().count(),
            PREVIEW_CHARS,
            "counted in characters; the space before the cut is dropped"
        );
        assert!(cut.starts_with("Привіт, світе! Привіт") && cut.ends_with("світе!…"));
        let emoji = "🎙️".repeat(PREVIEW_CHARS);
        assert!(
            preview(&emoji).ends_with('…'),
            "never split inside a byte sequence"
        );
    }

    #[test]
    fn day_headers_read_today_yesterday_or_the_date() {
        assert_eq!(day_text(Day::Today), "Today");
        assert_eq!(day_text(Day::Yesterday), "Yesterday");
        assert_eq!(
            day_text(Day::Date {
                year: 2026,
                month: 1,
                day: 9
            }),
            "2026-01-09"
        );
    }

    #[test]
    fn the_height_grows_with_the_open_steps_and_the_visible_rows_only() {
        let ready = section_height(&[], 0, 0, 0);
        assert_eq!(
            section_height(&[model(false)], 0, 0, 0),
            section_height(&[model(true)], 0, 0, 0) + MODEL_STATE_HEIGHT,
            "the model's state row"
        );
        assert!(section_height(&[model(true), mic(false, true)], 0, 0, 0) > ready);
        assert!(section_height(&[], 1, 0, 0) > ready, "a reason line");
        let five = section_height(&[], 0, 5, 1);
        assert_eq!(section_height(&[], 0, 50, 1), five, "more rows scroll");
        assert_eq!(section_height(&[], 0, 5, 9), section_height(&[], 0, 5, 5));
        assert!(section_height(&[], 0, 1, 1) > ready - tokens::EMPTY_STATE_HEIGHT);
    }
}
