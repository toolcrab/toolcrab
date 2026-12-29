//! The dictation section's rules, without GPUI: the setup steps still open, the main button,
//! the hint under it, the rows of the list with their texts, an open row's editor and player,
//! the search and the tag chips that narrow the list, the suggestion to add a language heard,
//! and the section's height.

use std::collections::HashSet;
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use serde_json::json;
use toolcrab_core::Command;
use toolcrab_core::calendar::{self, Day};
use toolcrab_platform::Permission;
use toolcrab_ui::action_row::Line;
use toolcrab_ui::phrase::{Hearing, Offer, Setup};
use toolcrab_ui::{key, t, tokens};

use super::language_picker::static_code;
use super::panel::{Phase, elapsed_text};
use super::panel_actions::{self, FieldShows, Left, ReviewActions};
use crate::commands::{
    DISMISS_LANGUAGE_HINT, MicAccess, mic_text, replacement_refusal, voice_command_name,
    voice_phrase_refusal,
};
use crate::service::builtin;
use crate::service::filter::{self, Filter};
use crate::service::replacements::{self, Replacement};
use crate::service::tags::{self, NameError, Tag, TagUse};
use crate::service::voice::{self, UserPhrase};
use crate::service::{
    Audio, Delivery, Dictation, Failure, MicProblem, ModelState, Playing, Probe, ProbeAsked,
    ProbeFailure, ProbeState, State,
};
use toolcrab_speech::models::Suggestion;
use toolcrab_ui::i18n::speech_language_name;

/// The list shows at most this many dictations, the newest.
pub const MAX_ROWS: usize = 200;
/// A row keeps at most this many characters of its text; it shows two lines of them.
const PREVIEW_CHARS: usize = 240;
/// What a replacement with an empty [`Replacement::written`] shows instead of it.
pub const REPLACEMENT_REMOVED: &str = key!("settings.dictation.replacement_removed");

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

/// The paste permission the setup asks about: `access` while a finished dictation is to be pasted
/// (`copy` and `auto_paste` on where the session offers pasting), else [`Permission::NotNeeded`].
pub fn paste_need(copy: bool, auto_paste: bool, offered: bool, access: Permission) -> Permission {
    if delivery(copy, auto_paste, offered) == Delivery::CopyAndPaste {
        access
    } else {
        Permission::NotNeeded
    }
}

/// The steps the setup block shows for `model`, the microphone permission `mic`, the paste
/// permission `paste` (from [`paste_need`]) and the `hotkey` set (a blank one counts as none),
/// where the session offers global hotkeys (`has_hotkeys`); none once every step that
/// [`Step::keeps_open`] is done. A step the system has no use for (a permission where none is
/// asked, the hotkey without global hotkeys) is never shown.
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

pub fn main_button(phase: Phase, running: bool, steps: &[Step]) -> MainButton {
    match phase {
        Phase::Recording => MainButton::Stop,
        Phase::Transcribing
        | Phase::Review { decoding: true }
        | Phase::Note { decoding: true, .. } => MainButton::Transcribing,
        Phase::Idle
        | Phase::Review { decoding: false }
        | Phase::Note {
            decoding: false, ..
        } if !running => MainButton::Dictate {
            blocked: Some(Blocker::NotRunning),
        },
        Phase::Idle
        | Phase::Review { decoding: false }
        | Phase::Note {
            decoding: false, ..
        } => MainButton::Dictate {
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

pub fn quick_button(phase: Phase, steps: &[Step]) -> QuickButton {
    match phase {
        Phase::Recording => QuickButton::Stop,
        Phase::Transcribing
        | Phase::Review { decoding: true }
        | Phase::Note { decoding: true, .. } => QuickButton::Transcribing,
        Phase::Idle
        | Phase::Review { decoding: false }
        | Phase::Note {
            decoding: false, ..
        } if steps.iter().any(|step| step.required() && !step.done()) => QuickButton::Setup,
        Phase::Idle
        | Phase::Review { decoding: false }
        | Phase::Note {
            decoding: false, ..
        } => QuickButton::Dictate,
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

/// The suggestion to add a language heard in a dictation
/// ([`crate::service::Snapshot::language_hint`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanguageHint {
    /// The offered code that "Add" appends to the chosen languages.
    pub code: &'static str,
    /// The section's sentence: what was heard and what is chosen.
    pub text: String,
    /// The panel's shorter sentence.
    pub short: String,
    pub add: String,
}

/// The suggestion for the language `heard` while `chosen` are the applied languages; `None`
/// without one, for a code the list does not offer (it could not be added) or one chosen.
pub fn language_hint(heard: Option<&str>, chosen: &[String]) -> Option<LanguageHint> {
    let code = static_code(heard?)?;
    if chosen.iter().any(|known| known == code) {
        return None;
    }
    let language = speech_language_name(code);
    let text = match chosen {
        [only] => t!(
            "dictation.language_hint.only",
            language = language,
            chosen = speech_language_name(only)
        ),
        _ => t!("dictation.language_hint.several", language = language),
    };
    Some(LanguageHint {
        code,
        text,
        short: t!("dictation.language_hint.short", language = language),
        add: t!("dictation.language_hint.add", language = language),
    })
}

/// What the suggestion's × sends.
pub fn dismiss_hint() -> Command {
    Command::new(DISMISS_LANGUAGE_HINT, json!({}))
}

/// One command's line under the voice commands switch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceRow {
    pub command: voice::Command,
    pub name: String,
    /// The main phrase of each chosen language, in their order; the other built-in phrases
    /// work too, unlisted.
    pub builtin: Vec<&'static str>,
    /// The user's phrases of this command, in the order added.
    pub own: Vec<String>,
}

/// Every command, in [`voice::Command`] order, with the first phrase of each `chosen` language
/// ([`voice::phrases`]) and the user's phrases `own`.
pub fn voice_rows(chosen: &[String], own: &[UserPhrase]) -> Vec<VoiceRow> {
    let locale = toolcrab_ui::i18n::locale();
    let rows = voice::Command::ALL.map(|command| VoiceRow {
        command,
        name: voice_command_name(&locale, command),
        builtin: chosen
            .iter()
            .flat_map(|lang| voice::phrases(lang))
            .filter(|(known, _)| *known == command)
            .filter_map(|(_, phrases)| phrases.first().copied())
            .collect(),
        own: own
            .iter()
            .filter(|p| p.command == command)
            .map(|p| p.phrase.clone())
            .collect(),
    });
    rows.into()
}

/// The phrase the form of `command` sends, cleaned, or the refusal in `locale`; `own` and
/// `commands` are the user's phrases and own commands as the service lists them.
pub fn voice_phrase_to_add(
    locale: &str,
    own: &[UserPhrase],
    commands: &[voice::OwnCommand],
    command: voice::Command,
    phrase: &str,
) -> Result<UserPhrase, String> {
    voice::add(&mut own.to_vec(), commands, command, phrase)
        .map_err(|error| voice_phrase_refusal(locale, &error))
}

/// What the microphone's last problem says, as the system's microphone permission reads now.
pub fn mic_problem_text(problem: &MicProblem) -> String {
    mic_problem_text_with(problem, toolcrab_platform::microphone())
}

/// [`mic_problem_text`] for `permission`: a microphone that did not open or stays silent while
/// the permission reads blocked says so, not the device's raw error.
pub fn mic_problem_text_with(problem: &MicProblem, permission: Permission) -> String {
    if is_blocked(problem, permission) {
        return t!(crate::commands::MIC_BLOCKED);
    }
    mic_text(&toolcrab_ui::i18n::locale(), problem)
}

fn is_blocked(problem: &MicProblem, permission: Permission) -> bool {
    matches!(problem, MicProblem::Failed(_) | MicProblem::Silent)
        && permission == (Permission::Missing { can_request: false })
}

/// [`mic_problem_text_with`] for a phrase said for a field: short, and without the dictation.
pub fn phrase_mic_text(problem: &MicProblem, permission: Permission) -> String {
    if is_blocked(problem, permission) {
        return t!(PHRASE_MIC_BLOCKED);
    }
    mic_problem_text_with(problem, permission)
}

/// Why the microphone does not start for a phrase; `None` when it could.
pub fn phrase_mic_refusal(access: MicAccess) -> Option<String> {
    match access {
        MicAccess::Go => None,
        MicAccess::Ask => Some(t!("settings.dictation.voice_phrase_mic_asked")),
        MicAccess::Blocked => Some(t!(PHRASE_MIC_BLOCKED)),
    }
}

const PHRASE_MIC_BLOCKED: &str = key!("settings.dictation.voice_phrase_mic_blocked");

/// Whether a phrase can be heard with the service's `model` (`None`: it does not run), whose
/// download would fetch `to_fetch` bytes.
pub fn phrase_offer(model: Option<&ModelState>, to_fetch: u64) -> Offer {
    match model {
        None => Offer::Absent,
        Some(model) => Setup::of(model, to_fetch).map_or(Offer::Ready, Offer::NeedsSetup),
    }
}

/// Where `owner`'s phrase is, from the service's last `probe` and the last start it was `asked`
/// for. Owners count up and starts reach the service in their order, so an owner past `asked`
/// still waits for its start.
pub fn phrase_hearing(owner: u64, probe: Option<&Probe>, asked: Option<ProbeAsked>) -> Hearing {
    if let Some(probe) = probe.filter(|p| p.owner == Some(owner)) {
        return probe_hearing(&probe.state);
    }
    match asked {
        Some(asked) if asked.owner == owner && asked.refused => {
            probe_hearing(&ProbeState::Failed(ProbeFailure::Busy))
        }
        Some(asked) if asked.owner >= owner => Hearing::Dropped,
        _ => Hearing::Listening,
    }
}

fn probe_hearing(state: &ProbeState) -> Hearing {
    Hearing::Done(match state {
        ProbeState::Listening => return Hearing::Listening,
        ProbeState::Decoding => return Hearing::Decoding,
        ProbeState::Heard(text) => Ok(text.clone()),
        ProbeState::Nothing => Err(t!("settings.dictation.voice_phrase_nothing")),
        ProbeState::Failed(ProbeFailure::Busy) => Err(t!("settings.dictation.voice_phrase_busy")),
        ProbeState::Failed(ProbeFailure::NoModel) => {
            Err(t!("settings.dictation.voice_phrase_no_model"))
        }
        ProbeState::Failed(ProbeFailure::Mic(problem)) => {
            Err(phrase_mic_text(problem, toolcrab_platform::microphone()))
        }
        ProbeState::Failed(ProbeFailure::Fault(fault)) => Err(t!(fault.cause.text())),
        ProbeState::Failed(ProbeFailure::Decode(failure)) => Err(match failure {
            Failure::Model => t!(failure.text()),
            Failure::Audio | Failure::Decoder => t!("settings.dictation.voice_phrase_failed"),
        }),
    })
}

/// What a row of the list needs of a dictation.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub id: String,
    /// Unix ms.
    pub started_at: u64,
    pub duration_ms: u64,
    pub state: State,
    /// Pending until the speech model is there.
    pub waiting: bool,
    /// The text on one line, at most [`PREVIEW_CHARS`] characters (cut with "…").
    pub preview: String,
    /// What it failed on, when known.
    pub failure: Option<Failure>,
    /// Its text was changed by hand ([`Dictation::edited_at`]).
    pub edited: bool,
}

/// The text on one line: runs of white space as one space, cut after [`PREVIEW_CHARS`]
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

/// The dictations the list holds, of `dictations` (newest first): at most [`MAX_ROWS`], without
/// the one that records (the button shows it).
pub fn listed(dictations: &[Dictation]) -> Vec<Dictation> {
    dictations
        .iter()
        .filter(|d| d.state != State::Recording)
        .take(MAX_ROWS)
        .cloned()
        .collect()
}

/// The row of each of the `listed` dictations, in their order.
pub fn items(listed: &[Dictation]) -> Vec<Item> {
    listed
        .iter()
        .map(|d| Item {
            id: d.id.clone(),
            started_at: d.started_at,
            duration_ms: d.duration_ms,
            state: d.state,
            waiting: d.waiting.is_some(),
            preview: preview(&d.text),
            failure: d.failure,
            edited: d.edited_at.is_some(),
        })
        .collect()
}

/// What one view of the list is narrowed to: a search and the chips picked.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Narrow {
    pub query: String,
    /// Ids of the picked tags; a row needs every one ([`Filter::tags`]).
    pub tags: Vec<String>,
    /// Only the rows without a tag; never together with `tags` ([`Filter::untagged`]).
    pub untagged: bool,
}

/// A chip of the chips row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChipId {
    /// A tag's id.
    Tag(String),
    Untagged,
}

impl Narrow {
    /// Picks or unpicks `chip`. "Untagged" and the tags exclude each other, as [`Filter`] refuses
    /// both: picking one unpicks the other.
    pub fn toggle(&mut self, chip: &ChipId) {
        match chip {
            ChipId::Untagged => {
                self.untagged = !self.untagged;
                self.tags.clear();
            }
            ChipId::Tag(id) => {
                self.untagged = false;
                if let Some(at) = self.tags.iter().position(|picked| picked == id) {
                    self.tags.remove(at);
                } else {
                    self.tags.push(id.clone());
                }
            }
        }
    }

    /// Unpicks the tags no tag has any more (deleted while picked).
    pub fn forget_gone(&mut self, tags: &[TagUse]) {
        self.tags
            .retain(|id| tags.iter().any(|known| known.tag.id == *id));
    }

    /// Whether the Prompt chip is picked: only then do dictations with the built-in tag show.
    pub fn prompts(&self) -> bool {
        self.tags.iter().any(|id| id == tags::PROMPT)
    }

    /// Whether the search has words or a chip is picked.
    pub fn narrows(&self) -> bool {
        !self.query.trim().is_empty() || !self.tags.is_empty() || self.untagged
    }

    fn filter(&self) -> Filter {
        let query = self.query.trim();
        Filter {
            tags: self.tags.clone(),
            untagged: self.untagged && self.tags.is_empty(),
            query: (!query.is_empty()).then(|| query.to_string()),
            ..Filter::default()
        }
    }
}

/// A row the narrowed list shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    /// Its place among the listed dictations.
    pub index: usize,
    /// With a search, the text around the match on one line and the byte ranges of the
    /// search's words in it; `None` without a search or without text.
    pub snippet: Option<(String, Vec<Range<usize>>)>,
}

/// Whether `d` carries the built-in tag.
fn is_prompt(d: &Dictation) -> bool {
    d.labels.iter().any(|id| id == tags::PROMPT)
}

/// The ids of `listed` that the search and the picked chips of `narrow` let through, prompts
/// included; picked tags that `tags` no longer has are ignored.
fn passing<'a>(listed: &'a [Dictation], tags: &[TagUse], narrow: &Narrow) -> HashSet<&'a str> {
    let mut narrow = narrow.clone();
    narrow.forget_gone(tags);
    let known = shown_tags(tags);
    match filter::filter(listed, &known, &narrow.filter()) {
        Ok(found) => found.into_iter().map(|d| d.id.as_str()).collect(),
        Err(_) => listed.iter().map(|d| d.id.as_str()).collect(),
    }
}

/// The rows of `listed` that `narrow` lets through, in their order; every row but the prompts
/// when nothing narrows. A prompt shows only while the Prompt chip is picked
/// ([`Narrow::prompts`]). Picked tags that `tags` no longer has are ignored.
pub fn shown(listed: &[Dictation], tags: &[TagUse], narrow: &Narrow) -> Vec<Shown> {
    let found = passing(listed, tags, narrow);
    let prompts = narrow.prompts();
    let query = narrow.query.trim();
    listed
        .iter()
        .enumerate()
        .filter(|(_, d)| found.contains(d.id.as_str()) && (prompts || !is_prompt(d)))
        .map(|(index, d)| {
            let line = (!query.is_empty())
                .then(|| d.text.split_whitespace().collect::<Vec<_>>().join(" "))
                .filter(|line| !line.is_empty());
            let snippet = line.map(|line| {
                let snippet = filter::snippet(&line, query);
                let ranges = matches(&snippet, query);
                (snippet, ranges)
            });
            Shown { index, snippet }
        })
        .collect()
}

/// The byte ranges in `text` where a word of `query` occurs, ignoring case; sorted, with
/// overlapping or touching ones merged.
///
/// Decision record: `docs/adr/0086-lowercase-search-offsets.md`.
pub fn matches(text: &str, query: &str) -> Vec<Range<usize>> {
    let mut lower = String::new();
    let mut origin: Vec<Range<usize>> = Vec::new();
    for (at, c) in text.char_indices() {
        for l in c.to_lowercase() {
            lower.push(l);
            origin.resize(lower.len(), at..at + c.len_utf8());
        }
    }
    let mut found: Vec<Range<usize>> = query
        .split_whitespace()
        .map(str::to_lowercase)
        .flat_map(|word| {
            lower
                .match_indices(word.as_str())
                .map(|(at, hit)| origin[at].start..origin[at + hit.len() - 1].end)
                .collect::<Vec<_>>()
        })
        .collect();
    found.sort_by_key(|range| (range.start, range.end));
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(found.len());
    for range in found {
        match merged.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => merged.push(range),
        }
    }
    merged
}

/// How many listed dictations the search and the other picked chips would show but hide for
/// carrying the built-in tag; 0 while the Prompt chip is picked.
pub fn hidden_prompts(listed: &[Dictation], tags: &[TagUse], narrow: &Narrow) -> usize {
    if narrow.prompts() {
        return 0;
    }
    let found = passing(listed, tags, narrow);
    listed
        .iter()
        .filter(|d| is_prompt(d) && found.contains(d.id.as_str()))
        .count()
}

/// How many dictations "Delete all prompts" removes: the finished ones with the built-in tag
/// ([`crate::service::DictationHandle::delete_prompts`]).
pub fn deletable_prompts(dictations: &[Dictation]) -> usize {
    dictations
        .iter()
        .filter(|d| d.state == State::Done && is_prompt(d))
        .count()
}

/// What the built-in tag's entry in the tags popover offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptAction {
    /// No finished prompt: nothing to delete.
    None,
    /// "Delete all prompts" with how many.
    Offer(usize),
    /// The question and its confirm, for how many.
    Confirm(usize),
}

/// The entry's action with `deletable` finished prompts, while `asking` (after the first click
/// and before Cancel or the confirm).
pub fn prompt_action(deletable: usize, asking: bool) -> PromptAction {
    match (deletable, asking) {
        (0, _) => PromptAction::None,
        (n, false) => PromptAction::Offer(n),
        (n, true) => PromptAction::Confirm(n),
    }
}

/// The name a tag is shown by: the built-in one's in the app's language.
pub fn tag_name(tag: &Tag) -> String {
    if tag.is_system() {
        t!("dictation.tags.prompt")
    } else {
        tag.name.clone()
    }
}

/// The tags of `tags`, each with the name it is shown by ([`tag_name`]).
fn shown_tags(tags: &[TagUse]) -> Vec<Tag> {
    tags.iter()
        .map(|u| Tag {
            name: tag_name(&u.tag),
            ..u.tag.clone()
        })
        .collect()
}

/// The built-in tag's use, then the user's tags in `tags`' order.
pub fn system_first(tags: &[TagUse]) -> Vec<TagUse> {
    let (mut order, user): (Vec<TagUse>, Vec<TagUse>) =
        tags.iter().cloned().partition(|u| u.tag.is_system());
    order.extend(user);
    order
}

/// A chip of the chips row as drawn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chip {
    pub id: ChipId,
    /// The tag's whole name ([`tag_name`]), or "Untagged".
    pub name: String,
    /// The dictations it finds.
    pub count: usize,
    pub selected: bool,
    /// The built-in tag's chip, drawn apart from the user's.
    pub system: bool,
}

/// The chips row: one chip per user tag in `tags`' order (most used first), then "Untagged"
/// while `untagged` listed dictations have no tag or it is picked, then the Prompt chip while
/// a dictation has the built-in tag or it is picked. "Untagged" needs a user tag; nothing at all
/// when no chip is left.
pub fn chips(tags: &[TagUse], untagged: usize, narrow: &Narrow) -> Vec<Chip> {
    let chip = |u: &TagUse| Chip {
        id: ChipId::Tag(u.tag.id.clone()),
        name: tag_name(&u.tag),
        count: u.count,
        selected: narrow.tags.contains(&u.tag.id),
        system: u.tag.is_system(),
    };
    let mut chips: Vec<Chip> = tags
        .iter()
        .filter(|u| !u.tag.is_system())
        .map(chip)
        .collect();
    if !chips.is_empty() && (untagged > 0 || narrow.untagged) {
        chips.push(Chip {
            id: ChipId::Untagged,
            name: t!("dictation.section.untagged"),
            count: untagged,
            selected: narrow.untagged,
            system: false,
        });
    }
    chips.extend(
        tags.iter()
            .filter(|u| u.tag.is_system() && (u.count > 0 || narrow.prompts()))
            .map(chip),
    );
    chips
}

/// Whether the chips row shows with nothing picked: a user tag exists or a dictation has the
/// built-in tag.
pub fn has_chips(tags: &[TagUse]) -> bool {
    tags.iter().any(|u| !u.tag.is_system() || u.count > 0)
}

/// How many of `listed` have no (known) tag.
pub fn untagged(listed: &[Dictation], tags: &[TagUse]) -> usize {
    let known: Vec<Tag> = tags.iter().map(|u| u.tag.clone()).collect();
    listed
        .iter()
        .filter(|d| tags::of(&known, d).is_empty())
        .count()
}

/// A chip shows at most this many characters of a name; the tooltip has the rest.
pub const CHIP_CHARS: usize = 16;

/// `name` cut to [`CHIP_CHARS`] characters, with "…" where it is cut.
pub fn short_name(name: &str) -> String {
    if name.chars().count() <= CHIP_CHARS {
        return name.to_string();
    }
    let mut cut: String = name.chars().take(CHIP_CHARS - 1).collect();
    cut.truncate(cut.trim_end().len());
    cut.push('…');
    cut
}

/// The tags of `d` in its order, each with the name it is shown by ([`tag_name`]); ids no tag
/// has are left out.
pub fn row_tags(tags: &[TagUse], d: &Dictation) -> Vec<Tag> {
    tags::of(&shown_tags(tags), d)
        .into_iter()
        .cloned()
        .collect()
}

/// The checklist of a row's tag popover: every tag, the built-in one first ([`system_first`]),
/// and whether `d` has it.
pub fn checklist(tags: &[TagUse], d: &Dictation) -> Vec<(Tag, bool)> {
    system_first(tags)
        .into_iter()
        .map(|u| {
            let on = d.labels.contains(&u.tag.id);
            (u.tag, on)
        })
        .collect()
}

/// The name to add to a dictation from the popover's field, cleaned; an existing tag's name (any
/// case) adds that tag, and so does the built-in tag's name in the app's language.
pub fn name_to_add(name: &str) -> Result<String, NameError> {
    let name = tags::clean(name)?;
    if name.to_lowercase() == t!("dictation.tags.prompt").to_lowercase() {
        return Ok(tags::PROMPT_NAME.to_string());
    }
    Ok(name)
}

/// The new name for tag `id` from the rename field, cleaned; refused when another tag has it.
pub fn name_to_rename(tags: &[TagUse], id: &str, name: &str) -> Result<String, NameError> {
    let name = tags::clean(name)?;
    let known: Vec<Tag> = tags.iter().map(|u| u.tag.clone()).collect();
    match tags::by_name(&known, &name).filter(|other| other.id != id) {
        Some(other) => Err(NameError::Taken(other.name.clone())),
        None => Ok(name),
    }
}

/// The settings line of `entry`: "heard → written", the removal said in words for an empty
/// `written`.
pub fn replacement_label(entry: &Replacement) -> String {
    let written = if entry.written.is_empty() {
        t!(REPLACEMENT_REMOVED)
    } else {
        entry.written.clone()
    };
    format!("{} → {written}", entry.heard)
}

/// The pair the settings' add row sends, cleaned, or the refusal in `locale`.
pub fn replacement_to_add(locale: &str, heard: &str, written: &str) -> Result<Replacement, String> {
    replacements::entry(heard, written).map_err(|error| replacement_refusal(locale, &error))
}

/// The pairs the service applies: the user's `mine`, then the built-in ones `builtin_on` and
/// `builtin_off` leave on that `mine` does not override.
pub fn known_replacements(
    mine: &[Replacement],
    builtin_on: bool,
    builtin_off: &[String],
) -> Vec<Replacement> {
    replacements::merged(mine, builtin::enabled(builtin_on, builtin_off))
}

/// Whether `known` already turns `heard` (any case and spacing) into exactly `written`.
pub fn writes_so(known: &[Replacement], heard: &str, written: &str) -> bool {
    let key = replacements::clean(heard).to_lowercase();
    known
        .iter()
        .any(|e| e.heard.to_lowercase() == key && e.written == written)
}

/// The pair "Always write it this way" offers after an edit of `before` into `after`
/// ([`replacements::learn`]): none for removed words, for a pair `known` already writes so, or
/// for one the service would refuse.
pub fn replacement_offer(
    before: &str,
    after: &str,
    known: &[Replacement],
) -> Option<(String, String)> {
    let (heard, written) = replacements::learn(before, after)?;
    let offered = !written.is_empty()
        && !writes_so(known, &heard, &written)
        && replacements::entry(&heard, &written).is_ok();
    offered.then_some((heard, written))
}

/// The pairs of `learned` ([`Dictation::learned`]) the open row names as taught: those the
/// user's `mine` still has, its heard words in any case and spacing, with the same `written`.
pub fn learned_lines(learned: &[Replacement], mine: &[Replacement]) -> Vec<Replacement> {
    learned
        .iter()
        .filter(|e| writes_so(mine, &e.heard, &e.written))
        .cloned()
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
    /// With what it failed on, when known.
    Failed(Option<Failure>),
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
    /// Marked "edited" on its time line.
    pub edited: bool,
}

/// The row of `item`, `offset` seconds east of UTC.
pub fn row_view(item: &Item, offset: i32) -> RowView {
    let status = match item.state {
        State::Done if item.preview.is_empty() => Status::Empty,
        State::Done => Status::Done,
        State::Failed => Status::Failed(item.failure),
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
        edited: item.edited,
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
        Status::Failed(Some(failure)) => Some(t!(failure.text())),
        Status::Failed(None) => Some(t!("dictation.notice.failed")),
    }
}

/// Whether the row of `d` opens to its whole text: only one with words. A row waiting,
/// transcribing from nothing or failed without words has nothing to open.
pub fn expandable(d: &Dictation) -> bool {
    !d.text.trim().is_empty()
}

/// The open row after a click on the text of `clicked` while `open` is open: the open one
/// closes, another with words opens instead (one row open at a time), one without words
/// changes nothing.
pub fn click_open(open: Option<&str>, clicked: &Dictation) -> Option<String> {
    if open == Some(clicked.id.as_str()) {
        None
    } else if expandable(clicked) {
        Some(clicked.id.clone())
    } else {
        open.map(str::to_string)
    }
}

/// The open row over a change of `listed`: forgotten once its dictation is gone (deleted, or
/// past the newest [`MAX_ROWS`]) or has no words. One hidden by a search or the chips stays open,
/// and shows open again when the list lets it through.
pub fn still_open(open: Option<String>, listed: &[Dictation]) -> Option<String> {
    open.filter(|id| listed.iter().any(|d| d.id == *id && expandable(d)))
}

/// The whole text of an open row, as dictated (line breaks kept, the ends trimmed), and the
/// byte ranges of `query`'s words in it: none without a search.
pub fn full_text(d: &Dictation, query: &str) -> (String, Vec<Range<usize>>) {
    let text = d.text.trim().to_string();
    let ranges = matches(&text, query);
    (text, ranges)
}

/// Whether the open row of `d` offers "Continue recording", as the service takes
/// [`crate::commands::REVIEW_CONTINUE`] with no review open: a finished dictation with its audio,
/// while nothing records, no review is open and no text action works on it (`acting`).
pub fn can_continue(d: &Dictation, recording: bool, review_open: bool, acting: bool) -> bool {
    d.state == State::Done && d.audio == Audio::Kept && !recording && !review_open && !acting
}

/// Whether the text of `d` can be edited: only a finished one ([`Dictation::edit`]).
pub fn can_edit(d: &Dictation) -> bool {
    d.state == State::Done
}

/// What Save does with the `typed` text of an editor opened on `original`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Save {
    /// Nothing but white space: the editor stays open and says [`crate::commands::EDIT_EMPTY`].
    Empty,
    /// The text as it was, its ends aside: the editor just closes.
    Unchanged,
    /// The text for [`crate::commands::EDIT`], its ends trimmed as the service keeps it.
    Send(String),
}

pub fn save_edit(original: &str, typed: &str) -> Save {
    let typed = typed.trim();
    if typed.is_empty() {
        Save::Empty
    } else if typed == original.trim() {
        Save::Unchanged
    } else {
        Save::Send(typed.to_string())
    }
}

/// The text actions of an open row as drawn ([`row_actions`]).
#[derive(Debug, Clone, PartialEq)]
pub struct RowActions {
    /// The line of action buttons, Cancel or nothing ([`panel_actions::left`]).
    pub left: Left,
    /// The line under it: the text model to download, or why the last action gave no text.
    pub line: Option<Line>,
    /// What shows in place of the text or the editor.
    pub shows: FieldShows,
    /// An action works on this dictation: its text is not to be edited, saved or copied now.
    pub locked: bool,
}

/// The text actions of the open row of `d` with `actions` ([`ReviewActions::of_dictation`]), its
/// editor holding `editor` (`None`: closed) and `fit` action buttons fitting; `None` for a
/// dictation without a final text, which takes none.
pub fn row_actions(
    d: &Dictation,
    actions: &ReviewActions,
    editor: Option<&str>,
    fit: usize,
) -> Option<RowActions> {
    if !can_edit(d) {
        return None;
    }
    let text = editor.unwrap_or(d.text.trim());
    Some(RowActions {
        left: panel_actions::left(actions, Some(text), false, fit),
        line: panel_actions::action_line(actions),
        shows: panel_actions::field_shows(actions),
        locked: actions.acting(),
    })
}

/// Whether an editor's `typed` text differs from its `original` (emptied counts).
pub fn edit_changed(original: &str, typed: &str) -> bool {
    save_edit(original, typed) != Save::Unchanged
}

/// The open row after a click on the text of `clicked`, while an editor with changes
/// (`pinned`) is open: its row stays open, so nothing typed is lost to a stray click; Cancel or
/// Save closes the editor. Without one it is [`click_open`].
pub fn click_open_editing(open: Option<&str>, clicked: &Dictation, pinned: bool) -> Option<String> {
    if pinned {
        open.map(str::to_string)
    } else {
        click_open(open, clicked)
    }
}

/// Whether the editor of dictation `id` stays over a change of the open row (`open`) or of
/// `listed`: never once the dictation is gone or no longer editable (nothing to save into);
/// else while its row is open, or while it has changes (`changed`).
pub fn keeps_editor(id: &str, open: Option<&str>, changed: bool, listed: &[Dictation]) -> bool {
    listed.iter().any(|d| d.id == id && can_edit(d)) && (open == Some(id) || changed)
}

/// What an open row shows of its recording.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Player {
    /// The audio was removed (retention): [`crate::commands::AUDIO_GONE`] instead of the controls.
    Gone,
    Controls {
        /// This dictation plays: Stop instead of Play, and the bar moves.
        playing: bool,
        /// False while a dictation records: Play is disabled, [`crate::commands::PLAY_RECORDING`]
        /// as its tooltip.
        can_play: bool,
        /// Where the playback is, at most `duration_ms`; 0 while it does not play.
        at_ms: u64,
        duration_ms: u64,
    },
}

/// The player of `d`'s open row, while `playing` plays at `position` and a dictation records
/// when `recording`. The length is the audio file's while it plays, else the recording's.
pub fn player(
    d: &Dictation,
    playing: Option<&Playing>,
    position: Option<Duration>,
    recording: bool,
) -> Player {
    if d.audio == Audio::Expired {
        return Player::Gone;
    }
    match playing.filter(|p| p.id == d.id) {
        Some(p) => Player::Controls {
            playing: true,
            can_play: true,
            at_ms: position
                .map_or(0, |at| at.as_millis() as u64)
                .min(p.duration_ms),
            duration_ms: p.duration_ms,
        },
        None => Player::Controls {
            playing: false,
            can_play: !recording,
            at_ms: 0,
            duration_ms: d.duration_ms,
        },
    }
}

/// The share of the bar filled at `at_ms` of `duration_ms`, `0.0..=1.0`; none without a length.
pub fn progress(at_ms: u64, duration_ms: u64) -> f32 {
    if duration_ms == 0 {
        return 0.0;
    }
    (at_ms as f64 / duration_ms as f64).clamp(0.0, 1.0) as f32
}

/// Where a click `x` pixels from the start of a bar `width` wide plays from, in ms of
/// `duration_ms`; `None` outside the bar or without a length. The end plays its last
/// millisecond: the service refuses to start at the end itself.
pub fn seek_ms(x: f32, width: f32, duration_ms: u64) -> Option<u64> {
    if duration_ms == 0 || width.is_nan() || width <= 0.0 || !(0.0..=width).contains(&x) {
        return None;
    }
    let at = (f64::from(x) / f64::from(width) * duration_ms as f64) as u64;
    Some(at.min(duration_ms - 1))
}

/// The player's time, `0:07 / 0:23`; past the end reads as the end.
pub fn play_time(at_ms: u64, duration_ms: u64) -> String {
    let text = |ms| elapsed_text(Duration::from_millis(ms));
    format!("{} / {}", text(at_ms.min(duration_ms)), text(duration_ms))
}

/// The `open` row's id while the list holds it among `shown`; `None` when the search or a chip
/// leaves it out. A row scrolled out of view is still shown.
pub fn shown_open(open: Option<&str>, shown: &[Shown], listed: &[Dictation]) -> Option<String> {
    open.filter(|id| shown.iter().any(|row| listed[row.index].id == *id))
        .map(str::to_string)
}

/// Whether this view stops the playback of `playing`: when its row was shown open
/// (`shown_before`) and no longer is (`shown_after`: collapsed, another row opened, or hidden by
/// the search or a chip). A view where it was never shown open leaves it alone, so another view
/// or an agent's playback goes on.
pub fn stops_playback(
    playing: Option<&str>,
    shown_before: Option<&str>,
    shown_after: Option<&str>,
) -> bool {
    playing.is_some() && playing == shown_before && shown_before != shown_after
}

/// An item of the list: a day's header, or a row by its place in [`Listing::shown`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowKind {
    Day(Day),
    Row(usize),
}

/// What identifies an item of the list across changes: a day, or a dictation's id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowKey {
    Day(Day),
    Row(String),
}

/// What the list's items are made from: the model's lists (by identity: the model makes new
/// ones on each change), the search and chips, and today's day number.
#[derive(Clone)]
pub struct ListSource {
    pub listed: Rc<Vec<Dictation>>,
    pub tags: Rc<Vec<TagUse>>,
    pub narrow: Narrow,
    pub today: i64,
}

impl ListSource {
    /// Whether a list made from `self` is still the list of `other`.
    pub fn same(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.listed, &other.listed)
            && Rc::ptr_eq(&self.tags, &other.tags)
            && self.narrow == other.narrow
            && self.today == other.today
    }
}

/// The list as drawn, made once per [`ListSource`].
pub struct Listing {
    pub source: ListSource,
    pub shown: Vec<Shown>,
    /// Each day's header before its rows.
    pub kinds: Vec<RowKind>,
    pub keys: Vec<RowKey>,
    /// [`hidden_prompts()`] of the source.
    pub hidden_prompts: usize,
    /// [`untagged()`] of the source.
    pub untagged: usize,
}

impl Listing {
    /// `day_of` tells the day a dictation started on, against `source.today`.
    pub fn new(source: ListSource, day_of: impl Fn(&Dictation) -> Day) -> Self {
        let (listed, tags) = (&source.listed, &source.tags);
        let shown = shown(listed, tags, &source.narrow);
        let kinds = row_kinds(&shown, |row| day_of(&listed[row.index]));
        let keys = kinds
            .iter()
            .map(|kind| match *kind {
                RowKind::Day(day) => RowKey::Day(day),
                RowKind::Row(at) => RowKey::Row(listed[shown[at].index].id.clone()),
            })
            .collect();
        Self {
            hidden_prompts: hidden_prompts(listed, tags, &source.narrow),
            untagged: untagged(listed, tags),
            shown,
            kinds,
            keys,
            source,
        }
    }

    /// The item of the row of dictation `id`, while it is shown.
    pub fn item_of(&self, id: &str) -> Option<usize> {
        self.keys
            .iter()
            .position(|key| matches!(key, RowKey::Row(row) if row == id))
    }
}

/// The items of the `shown` rows: each run of rows of one day (`day_of`) under its header.
pub fn row_kinds(shown: &[Shown], day_of: impl Fn(&Shown) -> Day) -> Vec<RowKind> {
    let runs = calendar::runs(shown, day_of);
    let mut kinds = Vec::with_capacity(shown.len() + runs.len());
    for (day, range) in runs {
        kinds.push(RowKind::Day(day));
        kinds.extend(range.map(RowKind::Row));
    }
    kinds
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
/// The open paste step's hint under its line ([`toolcrab_ui::permission::accessibility_hint`]),
/// wrapped to at most two lines.
pub const PASTE_HINT_HEIGHT: f32 = 2.0 * LINE_HEIGHT;
/// A row of the list: two lines of text and the time line, with padding.
pub const ROW_HEIGHT: f32 = 62.0;
/// A day header.
pub const DAY_HEIGHT: f32 = 22.0;
/// The chips row (extra-small buttons); more chips wrap into the list's room.
pub const CHIPS_HEIGHT: f32 = 22.0;
/// The list is sized for this many rows; more scroll.
const VISIBLE_ROWS: usize = 5;
/// An open row's text scrolls past this height (about eight lines), so one open row leaves
/// room for others in a full list; the section's height does not change when a row opens.
pub const OPEN_TEXT_MAX_HEIGHT: f32 = 136.0;
/// A line of an open row's controls: the player with Edit, the text actions (or the line to get
/// their model), Cancel and Save, or the offer.
pub const OPEN_CONTROLS_HEIGHT: f32 = 24.0;
const _: () = {
    let list = VISIBLE_ROWS as f32 * (ROW_HEIGHT + tokens::ROW_GAP) + DAY_HEIGHT;
    // Text (or the editor), the player, the text actions, Cancel and Save (or the replacement
    // offer), two notes (an empty text or an action's failure, the speaker) and the time line,
    // 2 px apart, with padding.
    let open_row =
        OPEN_TEXT_MAX_HEIGHT + 3.0 * OPEN_CONTROLS_HEIGHT + 3.0 * LINE_HEIGHT + 6.0 * 2.0 + 8.0;
    assert!(
        open_row + ROW_HEIGHT + tokens::ROW_GAP <= list,
        "another row stays in sight beside an open one in a full list"
    );
    assert!(
        OPEN_TEXT_MAX_HEIGHT > ROW_HEIGHT,
        "open shows more than closed"
    );
};

/// A line of the language suggestion's sentence; it shows at most two.
pub const LANGUAGE_HINT_LINE: f32 = 18.0;
/// The language suggestion's row of buttons.
pub const LANGUAGE_HINT_BUTTONS: f32 = 24.0;
/// The language suggestion's box at most: two lines over its buttons, padded and bordered.
pub const LANGUAGE_HINT_HEIGHT: f32 =
    2.0 * LANGUAGE_HINT_LINE + 6.0 + LANGUAGE_HINT_BUTTONS + 2.0 * 8.0 + 2.0;

/// The height the section wants with `steps` open setup steps, `notes` lines of reasons under
/// the button, and `rows` dictations in `days` day runs (the visible part), with the search
/// field over any rows and the chips row while `chips`. It does not follow a search, so the
/// section keeps its size while one is typed.
pub fn section_height(steps: &[Step], notes: usize, rows: usize, days: usize, chips: bool) -> f32 {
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
    let search = if rows > 0 {
        tokens::SEARCH_HEIGHT + tokens::GAP
    } else {
        0.0
    };
    let chips = if rows > 0 && chips {
        CHIPS_HEIGHT + tokens::GAP
    } else {
        0.0
    };
    setup + top + tokens::GAP + search + chips + list
}

/// What the line under the model's state says of the chosen model for this computer
/// ([`toolcrab_speech::models::suggest`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Advice {
    /// The chosen model is the one for this computer; `light`: a lighter one, less accurate.
    Fits { light: bool },
    /// Model `id` suits this computer, not the chosen one; `light` as for `Fits`.
    Switch { id: &'static str, light: bool },
    /// Dictation is slow here with any model.
    Slow,
}

/// The advice for model `chosen` where `suggestion` is this computer's.
pub fn advice(chosen: &str, suggestion: Suggestion) -> Advice {
    let (id, light) = match suggestion {
        Suggestion::Use(id) => (id, false),
        Suggestion::Light(id) => (id, true),
        Suggestion::NotRecommended => return Advice::Slow,
    };
    if id == chosen {
        Advice::Fits { light }
    } else {
        Advice::Switch { id, light }
    }
}

/// The downloaded models that may be deleted: all of `downloaded` but `chosen`.
pub fn removable(downloaded: &[&'static str], chosen: &str) -> Vec<&'static str> {
    downloaded
        .iter()
        .copied()
        .filter(|id| *id != chosen)
        .collect()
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
        let failed = ModelState::Failed(crate::service::DownloadFailure {
            cause: crate::service::FailureCause::Network,
            detail: "offline".into(),
        });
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
    fn steps_know_whether_they_are_done_and_required() {
        assert!(model(true).done() && model(true).required());
        assert!(!mic(false, true).done() && mic(false, true).required());
        assert!(!hotkey(None).done() && !hotkey(None).required());
        assert!(hotkey(Some("f5")).done());
    }

    #[test]
    fn the_note_after_a_quiet_stop_keeps_the_buttons_of_what_decodes() {
        use crate::service::NoteState;
        for state in [NoteState::Saving, NoteState::Saved { until_ms: 1 }] {
            let note = |decoding| Phase::Note { state, decoding };
            assert_eq!(main_button(note(true), true, &[]), MainButton::Transcribing);
            assert_eq!(quick_button(note(true), &[]), QuickButton::Transcribing);
            assert_eq!(
                main_button(note(false), true, &[]),
                MainButton::Dictate { blocked: None },
                "a new dictation may start, which ends the note"
            );
            assert_eq!(
                main_button(note(false), false, &[]),
                MainButton::Dictate {
                    blocked: Some(Blocker::NotRunning)
                }
            );
            assert_eq!(quick_button(note(false), &[]), QuickButton::Dictate);
            assert_eq!(
                quick_button(note(false), &[model(false)]),
                QuickButton::Setup
            );
        }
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
    fn a_review_shows_the_buttons_of_the_phase_it_is_in_without_a_review() {
        let missing = [model(false), mic(false, false)];
        for steps in [&[][..], &[model(true)][..], &missing[..]] {
            for running in [false, true] {
                assert_eq!(
                    main_button(Phase::Review { decoding: true }, running, steps),
                    main_button(Phase::Transcribing, running, steps)
                );
                assert_eq!(
                    main_button(Phase::Review { decoding: false }, running, steps),
                    main_button(Phase::Idle, running, steps),
                    "a new start ends the review"
                );
            }
            assert_eq!(
                quick_button(Phase::Review { decoding: true }, steps),
                QuickButton::Transcribing
            );
            assert_eq!(
                quick_button(Phase::Review { decoding: false }, steps),
                quick_button(Phase::Idle, steps)
            );
        }
        assert_eq!(
            quick_button(Phase::Review { decoding: false }, &missing),
            QuickButton::Setup
        );
    }

    fn chosen(codes: &[&str]) -> Vec<String> {
        codes.iter().map(|code| code.to_string()).collect()
    }

    #[test]
    fn a_language_heard_is_suggested_with_its_name_and_what_is_chosen() {
        let hint = language_hint(Some("uk"), &chosen(&["en"])).unwrap();
        assert_eq!(hint.code, "uk");
        assert_eq!(
            hint.text,
            "Sounds like Українська. Dictation is set to English only."
        );
        assert_eq!(hint.short, "Sounds like Українська.");
        assert_eq!(hint.add, "Add Українська");
        let several = language_hint(Some("uk"), &chosen(&["en", "de"])).unwrap();
        assert_eq!(
            several.text,
            "Sounds like Українська. Українська is not among your dictation languages."
        );
        assert_eq!(
            several.short, hint.short,
            "the panel's line names no choice"
        );
        assert_eq!(
            language_hint(Some("de"), &chosen(&["fr"])).unwrap().text,
            "Sounds like Deutsch. Dictation is set to Français only.",
            "the one chosen named by its own name"
        );
        assert_eq!(
            language_hint(Some("uk"), &[]).unwrap().text,
            several.text,
            "no choice applied yet is not one language"
        );
    }

    #[test]
    fn nothing_is_suggested_without_a_language_or_for_one_that_cannot_be_added() {
        let en = chosen(&["en"]);
        assert_eq!(language_hint(None, &en), None, "nothing heard");
        assert_eq!(language_hint(Some("en"), &en), None, "chosen already");
        assert_eq!(
            language_hint(Some("uk"), &chosen(&["en", "uk"])),
            None,
            "added meanwhile"
        );
        for not_offered in ["cy", "xx", "", "auto", "UK", "uk "] {
            assert_eq!(
                language_hint(Some(not_offered), &en),
                None,
                "{not_offered:?}"
            );
        }
    }

    #[test]
    fn dismissing_sends_the_command_that_clears_the_suggestion() {
        let command = dismiss_hint();
        assert_eq!(command.name, DISMISS_LANGUAGE_HINT);
        let spec = crate::commands::specs()
            .into_iter()
            .find(|spec| spec.name == command.name)
            .expect("a command of the feature");
        assert_eq!(toolcrab_core::validate_args(&spec, &command.args), Ok(()));
        assert_eq!(
            spec.effect,
            toolcrab_core::Effect::Idempotent,
            "a second click changes nothing"
        );
    }

    /// Each row's name and built-in phrases, with the switch on and no phrases of the user's.
    fn by_command(chosen: &[String]) -> Vec<(String, Vec<&'static str>)> {
        voice_rows(chosen, &[])
            .into_iter()
            .map(|row| (row.name, row.builtin))
            .collect()
    }

    fn own(command: voice::Command, phrase: &str) -> UserPhrase {
        UserPhrase {
            command,
            phrase: phrase.into(),
        }
    }

    fn probe(owner: Option<u64>, state: ProbeState) -> Probe {
        Probe {
            seq: 1,
            owner,
            state,
        }
    }

    fn asked(owner: u64, refused: bool) -> Option<ProbeAsked> {
        Some(ProbeAsked { owner, refused })
    }

    #[test]
    fn a_phrase_is_offered_with_the_model_and_needs_setup_without_it() {
        let failed = ModelState::Failed(crate::service::DownloadFailure {
            cause: crate::service::FailureCause::Network,
            detail: "offline".into(),
        });
        let downloading = ModelState::Downloading { done: 1, total: 2 };
        assert_eq!(phrase_offer(None, 9), Offer::Absent);
        let ModelState::Failed(why) = failed.clone() else {
            unreachable!()
        };
        for (model, setup) in [
            (&MISSING, Setup::Missing { bytes: 9 }),
            (&downloading, Setup::Downloading { percent: 50 }),
            (&failed, Setup::Failed(why)),
        ] {
            let offer = phrase_offer(Some(model), 9);
            assert_eq!(offer, Offer::NeedsSetup(setup), "{model:?}");
        }
        assert_eq!(phrase_offer(Some(&READY), 0), Offer::Ready);
    }

    #[test]
    fn a_probe_is_only_its_owner_s() {
        let heard = probe(Some(2), ProbeState::Heard("that will do".into()));
        let done = Hearing::Done(Ok("that will do".into()));
        let at = |owner| phrase_hearing(owner, Some(&heard), asked(2, false));
        assert_eq!(at(2), done);
        assert_eq!(at(1), Hearing::Dropped, "the older one was replaced");
        assert_eq!(at(3), Hearing::Listening, "its start is on its way");
        let nobodys = probe(None, ProbeState::Heard("from the terminal".into()));
        assert_eq!(
            phrase_hearing(2, Some(&nobodys), asked(2, false)),
            Hearing::Dropped
        );
        for (state, hearing) in [
            (ProbeState::Listening, Hearing::Listening),
            (ProbeState::Decoding, Hearing::Decoding),
        ] {
            let running = probe(Some(2), state);
            assert_eq!(phrase_hearing(2, Some(&running), asked(2, false)), hearing);
        }
    }

    #[test]
    fn a_start_is_awaited_then_refused_or_dropped() {
        assert_eq!(phrase_hearing(1, None, None), Hearing::Listening);
        assert_eq!(phrase_hearing(1, None, asked(1, false)), Hearing::Dropped);
        let others = probe(Some(1), ProbeState::Listening);
        let busy = Hearing::Done(Err(t!("settings.dictation.voice_phrase_busy")));
        assert_eq!(phrase_hearing(2, Some(&others), asked(2, true)), busy);
        assert_eq!(
            phrase_hearing(1, Some(&others), asked(2, true)),
            Hearing::Listening,
            "the running one is untouched"
        );
        assert_eq!(phrase_hearing(2, None, asked(2, true)), busy);
    }

    #[test]
    fn a_probe_without_text_says_why_in_words() {
        use crate::service::{Cause, Fault};
        let why = |state| match phrase_hearing(1, Some(&probe(Some(1), state)), asked(1, false)) {
            Hearing::Done(Err(text)) => text,
            other => panic!("{other:?}"),
        };
        assert_eq!(
            why(ProbeState::Nothing),
            t!("settings.dictation.voice_phrase_nothing")
        );
        assert_eq!(
            why(ProbeState::Failed(ProbeFailure::Busy)),
            t!("settings.dictation.voice_phrase_busy")
        );
        assert_eq!(
            why(ProbeState::Failed(ProbeFailure::NoModel)),
            t!("settings.dictation.voice_phrase_no_model")
        );
        for problem in [
            MicProblem::Silent,
            MicProblem::NoDevice,
            MicProblem::Failed("gone".into()),
            MicProblem::DiskFull,
        ] {
            assert_eq!(
                why(ProbeState::Failed(ProbeFailure::Mic(problem.clone()))),
                phrase_mic_text(&problem, toolcrab_platform::microphone())
            );
        }
        for cause in Cause::ALL {
            let reason = "disk gone".into();
            let failed = ProbeFailure::Fault(Fault { cause, reason });
            assert_eq!(why(ProbeState::Failed(failed)), t!(cause.text()));
        }
        let decode = |failure| why(ProbeState::Failed(ProbeFailure::Decode(failure)));
        assert_eq!(decode(Failure::Model), t!(Failure::Model.text()));
        for failure in [Failure::Audio, Failure::Decoder] {
            assert_eq!(
                decode(failure),
                "The phrase could not be recognized. Say it again."
            );
        }
    }

    #[test]
    fn voice_phrases_of_english_alone_name_each_command_once() {
        let by_command = by_command(&chosen(&["en"]));
        let names: Vec<&str> = by_command.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(
            names,
            [
                "Stop recording",
                "New line",
                "New paragraph",
                "Delete the last part",
                "Stop and paste",
                "Stop, paste and send"
            ]
        );
        assert_eq!(
            by_command[0].1,
            ["stop recording"],
            "the main phrase only, not stop dictation or end recording"
        );
        assert_eq!(by_command[1].1, ["new line"], "a language's only phrase");
        assert!(by_command.iter().all(|(_, said)| said.len() == 1));
    }

    #[test]
    fn voice_phrases_keep_the_order_of_the_chosen_languages() {
        let ru_uk = by_command(&chosen(&["ru", "uk"]));
        assert_eq!(ru_uk.len(), 6, "the commands merge, not repeat");
        assert_eq!(
            ru_uk[4].1,
            ["закончить запись и вставить", "закінчити запис і вставити"]
        );
        assert_eq!(ru_uk[1].1, ["новая строка", "новий рядок"]);
        let uk_ru = by_command(&chosen(&["uk", "ru"]));
        assert_eq!(uk_ru[1].1, ["новий рядок", "новая строка"]);
        let three = by_command(&chosen(&["en", "uk", "ru"]));
        assert_eq!(three[1].1, ["new line", "новий рядок", "новая строка"]);
        assert!(three.iter().all(|(_, said)| said.len() == 3), "one each");
        for (command, phrases) in voice::phrases("ru") {
            let i = voice::phrases("en")
                .iter()
                .position(|(known, _)| known == command)
                .unwrap();
            assert_eq!(
                three[i].1[2], phrases[0],
                "the first of the language's list"
            );
        }
    }

    #[test]
    fn a_language_without_voice_phrases_adds_nothing() {
        assert_eq!(
            by_command(&chosen(&["xx", "uk", "cy"])),
            by_command(&chosen(&["uk"])),
        );
        let xx_en = by_command(&chosen(&["xx", "en"]));
        assert_eq!(xx_en[3].1, ["delete last"]);
    }

    #[test]
    fn without_built_in_phrases_every_command_still_has_its_row_for_the_users_own() {
        for codes in [&["xx", "cy"][..], &[]] {
            let rows = voice_rows(&chosen(codes), &[]);
            let commands: Vec<voice::Command> = rows.iter().map(|row| row.command).collect();
            assert_eq!(commands, voice::Command::ALL, "{codes:?}");
            assert!(
                rows.iter()
                    .all(|row| row.builtin.is_empty() && row.own.is_empty())
            );
        }
    }

    #[test]
    fn each_row_shows_the_users_phrases_of_its_command_in_the_order_added() {
        let mine = [
            own(voice::Command::Stop, "that will do"),
            own(voice::Command::DeleteLast, "убери это"),
            own(voice::Command::Stop, "enough for now"),
        ];
        let rows = voice_rows(&chosen(&["en"]), &mine);
        assert_eq!(rows[0].own, ["that will do", "enough for now"]);
        assert_eq!(rows[0].builtin, ["stop recording"], "beside the built-in");
        assert!(rows[1].own.is_empty() && rows[2].own.is_empty());
        assert_eq!(rows[3].own, ["убери это"], "any language, any chosen ones");
    }

    #[test]
    fn the_phrase_form_cleans_its_phrase_or_says_why_in_the_users_language() {
        use voice::{Command as C, MAX_PHRASE_CHARS, PhraseError};
        let mine = [own(C::Stop, "that will do")];
        assert_eq!(
            voice_phrase_to_add("en", &mine, &[], C::NewLine, "  next \t one "),
            Ok(own(C::NewLine, "next one"))
        );
        let refused = |phrase: &str, command: C, error: PhraseError| {
            let text = voice_phrase_to_add("ru", &mine, &[], command, phrase).unwrap_err();
            assert_eq!(text, voice_phrase_refusal("ru", &error));
            assert_ne!(text, voice_phrase_refusal("en", &error), "translated");
            text
        };
        refused(" … ", C::Stop, PhraseError::Empty);
        let long = refused(
            &"ж ".repeat(MAX_PHRASE_CHARS),
            C::Stop,
            PhraseError::TooLong,
        );
        assert!(long.contains(&MAX_PHRASE_CHARS.to_string()), "{long}");
        refused("пауза", C::Stop, PhraseError::TooShort);
        let taken = refused("новая строка", C::Stop, PhraseError::Taken(C::NewLine));
        assert!(taken.contains("Новая строка"), "names the command: {taken}");
        let mine_taken = refused(
            "That will do!",
            C::NewParagraph,
            PhraseError::Taken(C::Stop),
        );
        assert!(mine_taken.contains("Остановить запись"), "{mine_taken}");
        refused("THAT WILL DO", C::Stop, PhraseError::Twice);
        assert_eq!(mine.len(), 1, "the list shown stays as it is");
    }

    #[test]
    fn a_phrase_of_an_own_command_is_refused_for_a_built_in_one_before_it_is_sent() {
        use voice::{Command as C, Effect, OwnCommand, PhraseError};
        let commands = [OwnCommand {
            id: "v0001".into(),
            name: "Sign off".into(),
            phrases: vec!["sign it off".into()],
            effect: Effect::Insert {
                text: "Best".into(),
            },
        }];
        let text = voice_phrase_to_add("en", &[], &commands, C::NewLine, " Sign it, off! ");
        assert_eq!(
            text,
            Err(voice_phrase_refusal(
                "en",
                &PhraseError::TakenByOwn("Sign off".into())
            ))
        );
        assert_eq!(text, Err("This phrase already does “Sign off”.".into()));
        assert!(
            voice_phrase_to_add("en", &[], &commands, C::NewLine, "sign it off later").is_ok(),
            "a longer phrase is another"
        );
        assert!(voice_phrase_to_add("en", &[], &[], C::NewLine, "sign it off").is_ok());
    }

    #[test]
    fn every_offered_language_can_be_suggested() {
        for (code, name) in toolcrab_ui::i18n::SPEECH_LANGUAGE_NAMES {
            let others = if code == "en" { ["de"] } else { ["en"] };
            let hint = language_hint(Some(code), &chosen(&others)).unwrap();
            assert_eq!(hint.code, code);
            assert_eq!(hint.add, format!("Add {name}"));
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
        d.started_at = 1_795_685_400_000;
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
                edited: false,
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
    fn a_failed_row_says_what_failed_without_the_english_error_and_can_be_retried() {
        for failure in Failure::ALL {
            let mut failed = dictation_in(State::Failed, "");
            failed.error = Some("whisper: error -7".into());
            failed.failure = Some(failure);
            let row = view(failed);
            assert_eq!(status_text(&row.status), Some(t!(failure.text())));
            assert!(row.can_retry && !row.can_copy);
        }
        let mut older = dictation_in(State::Failed, "Half a sentence");
        older.error = Some("whisper: error -7".into());
        older.failure = None;
        let row = view(older);
        assert_eq!(
            status_text(&row.status).as_deref(),
            Some("Dictation failed"),
            "saved before what failed was kept"
        );
        assert!(
            row.can_retry && row.can_copy,
            "the part decoded can be copied"
        );
    }

    #[test]
    fn the_recording_is_not_a_row_and_the_list_keeps_the_newest_two_hundred() {
        assert!(listed(&[dictation_in(State::Recording, "")]).is_empty());
        let many: Vec<Dictation> = (0..MAX_ROWS + 5)
            .map(|n| {
                let mut d = dictation_in(State::Done, &format!("number {n}"));
                d.id = format!("id-{n}");
                d
            })
            .collect();
        let rows = items(&listed(&many));
        assert_eq!(rows.len(), MAX_ROWS);
        assert_eq!(rows[0].id, "id-0", "newest first, as given");
        assert_eq!(rows[MAX_ROWS - 1].id, format!("id-{}", MAX_ROWS - 1));
        assert!(listed(&many[..1]).len() == 1 && listed(&[]).is_empty());
        let mut with_recording = many[..3].to_vec();
        with_recording[1].state = State::Recording;
        let ids: Vec<String> = items(&listed(&with_recording))
            .into_iter()
            .map(|item| item.id)
            .collect();
        assert_eq!(ids, ["id-0", "id-2"], "one row per listed dictation");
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
        let ready = section_height(&[], 0, 0, 0, false);
        assert_eq!(
            section_height(&[model(false)], 0, 0, 0, false),
            section_height(&[model(true)], 0, 0, 0, false) + MODEL_STATE_HEIGHT,
            "the model's state row"
        );
        assert!(section_height(&[model(true), mic(false, true)], 0, 0, 0, false) > ready);
        assert!(section_height(&[], 1, 0, 0, false) > ready, "a reason line");
        let five = section_height(&[], 0, 5, 1, false);
        assert_eq!(
            section_height(&[], 0, 50, 1, false),
            five,
            "more rows scroll"
        );
        assert_eq!(
            section_height(&[], 0, 5, 9, false),
            section_height(&[], 0, 5, 5, false)
        );
        assert!(section_height(&[], 0, 1, 1, false) > ready - tokens::EMPTY_STATE_HEIGHT);
    }

    #[test]
    fn the_search_and_the_chips_add_their_rows_only_over_a_list() {
        let none = section_height(&[], 0, 0, 0, false);
        assert_eq!(
            section_height(&[], 0, 0, 0, true),
            none,
            "no dictations: no search field and no chips"
        );
        let list = section_height(&[], 0, 3, 1, false);
        let bare = 3.0 * (ROW_HEIGHT + tokens::ROW_GAP) + DAY_HEIGHT;
        assert_eq!(
            list - none,
            bare - tokens::EMPTY_STATE_HEIGHT + tokens::SEARCH_HEIGHT + tokens::GAP,
            "the search field over the rows"
        );
        assert_eq!(
            section_height(&[], 0, 3, 1, true) - list,
            CHIPS_HEIGHT + tokens::GAP,
            "one chips row"
        );
    }

    fn tag_use(id: &str, name: &str, count: usize) -> TagUse {
        TagUse {
            tag: Tag {
                id: id.into(),
                name: name.into(),
                created_at: 0,
            },
            count,
        }
    }

    fn tagged(id: &str, state: State, text: &str, labels: &[&str]) -> Dictation {
        let mut d = dictation_in(state, text);
        d.id = id.into();
        d.labels = labels.iter().map(|l| l.to_string()).collect();
        d
    }

    /// Newest first, as the list holds them.
    fn listed_fixture() -> (Vec<Dictation>, Vec<TagUse>) {
        let list = vec![
            tagged("e", State::Transcribing, "", &["t1"]),
            tagged("d", State::Done, "Plan the trip\nto  Kyiv", &["t2", "gone"]),
            tagged("c", State::Done, "Call the bank tomorrow", &[]),
            tagged("b", State::Done, "Привет, Мир: новая идея", &["t1", "t2"]),
            tagged("a", State::Failed, "", &[]),
        ];
        let tags = vec![
            tag_use("t1", "Работа", 2),
            tag_use("t2", "ideas", 2),
            tag_use("t3", "unused", 0),
        ];
        (list, tags)
    }

    fn ids(list: &[Dictation], shown: &[Shown]) -> Vec<String> {
        shown.iter().map(|s| list[s.index].id.clone()).collect()
    }

    fn narrow(query: &str, tags: &[&str], untagged: bool) -> Narrow {
        Narrow {
            query: query.into(),
            tags: tags.iter().map(|t| t.to_string()).collect(),
            untagged,
        }
    }

    #[test]
    fn nothing_narrowed_shows_every_row_in_order_without_snippets() {
        let (list, tags) = listed_fixture();
        let all = shown(&list, &tags, &Narrow::default());
        assert_eq!(ids(&list, &all), ["e", "d", "c", "b", "a"]);
        assert!(all.iter().all(|s| s.snippet.is_none()));
        assert!(!Narrow::default().narrows());
        assert!(!narrow("  \t ", &[], false).narrows(), "blank search");
        assert_eq!(
            ids(&list, &shown(&list, &tags, &narrow("   ", &[], false))),
            ["e", "d", "c", "b", "a"],
            "a blank search narrows nothing"
        );
        assert!(shown(&[], &tags, &narrow("x", &["t1"], false)).is_empty());
        assert!(shown(&[], &[], &Narrow::default()).is_empty());
    }

    #[test]
    fn a_search_finds_text_in_any_case_and_marks_the_match() {
        let (list, tags) = listed_fixture();
        let found = shown(&list, &tags, &narrow("BANK", &[], false));
        assert_eq!(ids(&list, &found), ["c"]);
        let (snippet, ranges) = found[0].snippet.clone().unwrap();
        assert_eq!(snippet, "Call the bank tomorrow");
        assert_eq!(&snippet[ranges[0].clone()], "bank");
        let cyrillic = shown(&list, &tags, &narrow("мир", &[], false));
        let (snippet, ranges) = cyrillic[0].snippet.clone().unwrap();
        assert_eq!(
            &snippet[ranges[0].clone()],
            "Мир",
            "byte ranges of two-byte letters"
        );
        let lines = shown(&list, &tags, &narrow("trip", &[], false));
        assert_eq!(
            lines[0].snippet.as_ref().unwrap().0,
            "Plan the trip to Kyiv",
            "the snippet is one line"
        );
        assert!(
            shown(&list, &tags, &narrow("zebra", &[], false)).is_empty(),
            "no match"
        );
        assert!(
            shown(&list, &tags, &narrow("bank zebra", &[], false)).is_empty(),
            "every word must occur"
        );
    }

    #[test]
    fn a_long_text_shows_the_part_around_the_match() {
        let long = format!("{} needle {}", "a ".repeat(100), "b ".repeat(100));
        let list = vec![tagged("x", State::Done, &long, &[])];
        let found = shown(&list, &[], &narrow("needle", &[], false));
        let (snippet, ranges) = found[0].snippet.clone().unwrap();
        assert!(
            snippet.starts_with('…') && snippet.ends_with('…'),
            "{snippet}"
        );
        assert_eq!(&snippet[ranges[0].clone()], "needle");
    }

    #[test]
    fn a_search_also_finds_tag_names_and_a_textless_row_shows_its_status() {
        let (list, tags) = listed_fixture();
        let found = shown(&list, &tags, &narrow("работа", &[], false));
        assert_eq!(ids(&list, &found), ["e", "b"]);
        assert_eq!(found[0].snippet, None, "transcribing, no text yet");
        let (snippet, ranges) = found[1].snippet.clone().unwrap();
        assert_eq!(snippet, "Привет, Мир: новая идея");
        assert!(ranges.is_empty(), "the match is in the tag name");
    }

    #[test]
    fn picked_tags_need_every_one_and_combine_with_the_search() {
        let (list, tags) = listed_fixture();
        assert_eq!(
            ids(&list, &shown(&list, &tags, &narrow("", &["t1"], false))),
            ["e", "b"],
            "a transcribing row stays under a tag"
        );
        assert_eq!(
            ids(
                &list,
                &shown(&list, &tags, &narrow("", &["t1", "t2"], false))
            ),
            ["b"]
        );
        assert_eq!(
            ids(&list, &shown(&list, &tags, &narrow("trip", &["t2"], false))),
            ["d"]
        );
        assert!(shown(&list, &tags, &narrow("trip", &["t1"], false)).is_empty());
        assert!(shown(&list, &tags, &narrow("", &["t3"], false)).is_empty());
    }

    #[test]
    fn untagged_counts_unknown_ids_as_no_tag() {
        let (list, tags) = listed_fixture();
        assert_eq!(
            ids(&list, &shown(&list, &tags, &narrow("", &[], true))),
            ["c", "a"]
        );
        assert_eq!(untagged(&list, &tags), 2);
        assert_eq!(untagged(&list, &[]), 5, "no tags: every row");
        assert_eq!(
            ids(&list, &shown(&list, &tags, &narrow("call", &[], true))),
            ["c"]
        );
    }

    #[test]
    fn a_tag_deleted_while_picked_is_ignored_and_forgotten() {
        let (list, mut tags) = listed_fixture();
        tags.retain(|u| u.tag.id != "t1");
        let picked = narrow("", &["t1", "t2"], false);
        assert_eq!(
            ids(&list, &shown(&list, &tags, &picked)),
            ["d", "b"],
            "only the tag that is left narrows"
        );
        assert_eq!(
            ids(&list, &shown(&list, &tags, &narrow("", &["t1"], false))),
            ["e", "d", "c", "b", "a"],
            "the only picked tag is gone: every row"
        );
        let mut kept = picked.clone();
        kept.forget_gone(&tags);
        assert_eq!(kept.tags, ["t2"]);
        kept.forget_gone(&[]);
        assert!(kept.tags.is_empty() && !kept.narrows());
    }

    #[test]
    fn untagged_and_tags_exclude_each_other_when_picked() {
        let mut picked = Narrow::default();
        picked.toggle(&ChipId::Tag("t1".into()));
        picked.toggle(&ChipId::Tag("t2".into()));
        assert_eq!(picked.tags, ["t1", "t2"]);
        assert!(!picked.untagged);
        picked.toggle(&ChipId::Tag("t1".into()));
        assert_eq!(picked.tags, ["t2"], "a second click unpicks");
        picked.toggle(&ChipId::Untagged);
        assert!(picked.tags.is_empty() && picked.untagged);
        picked.toggle(&ChipId::Tag("t3".into()));
        assert_eq!(picked.tags, ["t3"]);
        assert!(!picked.untagged);
        picked.toggle(&ChipId::Untagged);
        picked.toggle(&ChipId::Untagged);
        assert_eq!(
            picked,
            Narrow::default(),
            "untagged off again, the tags stay cleared"
        );
        let (list, tags) = listed_fixture();
        assert_eq!(
            ids(&list, &shown(&list, &tags, &narrow("", &["t1"], true))),
            ["e", "b"],
            "both set by hand: the tags win, nothing is refused"
        );
    }

    #[test]
    fn chips_follow_the_tags_order_and_show_untagged_only_when_it_finds_rows() {
        let (_, tags) = listed_fixture();
        let picked = narrow("", &["t2"], false);
        let row = chips(&tags, 2, &picked);
        let seen: Vec<(ChipId, &str, usize, bool)> = row
            .iter()
            .map(|c| (c.id.clone(), c.name.as_str(), c.count, c.selected))
            .collect();
        assert_eq!(
            seen,
            [
                (ChipId::Tag("t1".into()), "Работа", 2, false),
                (ChipId::Tag("t2".into()), "ideas", 2, true),
                (ChipId::Tag("t3".into()), "unused", 0, false),
                (ChipId::Untagged, "Untagged", 2, false),
            ]
        );
        assert_eq!(
            chips(&tags, 0, &Narrow::default()).len(),
            3,
            "no untagged rows"
        );
        let only_untagged = chips(&tags, 0, &narrow("", &[], true));
        assert!(
            only_untagged.last().unwrap().selected,
            "picked stays to be unpicked"
        );
        assert!(
            chips(&[], 5, &narrow("", &[], true)).is_empty(),
            "no tags: no chips"
        );
        assert!(
            chips(&tags, 0, &narrow("", &["gone"], false))
                .iter()
                .all(|c| !c.selected),
            "a gone tag selects nothing"
        );
    }

    #[test]
    fn many_tags_all_get_a_chip() {
        let tags: Vec<TagUse> = (0..120)
            .map(|i| tag_use(&format!("t{i}"), &format!("tag {i}"), 120 - i))
            .collect();
        let row = chips(&tags, 0, &Narrow::default());
        assert_eq!(row.len(), 120);
        assert_eq!(row[0].count, 120, "most used first");
    }

    #[test]
    fn long_names_are_cut_on_a_chip_by_characters() {
        assert_eq!(short_name("work"), "work");
        let exact = "ж".repeat(CHIP_CHARS);
        assert_eq!(short_name(&exact), exact, "exactly the limit stays");
        let long = "ж".repeat(40);
        let cut = short_name(&long);
        assert_eq!(cut.chars().count(), CHIP_CHARS);
        assert!(cut.ends_with('…'));
        assert_eq!(
            short_name("fifteen letters x"),
            "fifteen letters…",
            "no space before the mark"
        );
        assert_eq!(short_name(""), "");
    }

    #[test]
    fn a_row_shows_its_known_tags_in_its_order() {
        let (list, tags) = listed_fixture();
        let names = |d: &Dictation| -> Vec<String> {
            row_tags(&tags, d).into_iter().map(|tag| tag.name).collect()
        };
        assert_eq!(names(&list[1]), ["ideas"], "an unknown id is left out");
        assert_eq!(names(&list[3]), ["Работа", "ideas"]);
        assert!(row_tags(&tags, &list[2]).is_empty());
        assert!(row_tags(&[], &list[3]).is_empty());
    }

    #[test]
    fn the_checklist_lists_every_tag_and_ticks_the_rows_own() {
        let (list, tags) = listed_fixture();
        let ticks: Vec<(String, bool)> = checklist(&tags, &list[3])
            .into_iter()
            .map(|(tag, on)| (tag.id, on))
            .collect();
        assert_eq!(
            ticks,
            [("t1", true), ("t2", true), ("t3", false)].map(|(id, on)| (id.to_string(), on))
        );
        assert!(checklist(&[], &list[3]).is_empty());
        assert!(checklist(&tags, &list[2]).iter().all(|(_, on)| !on));
    }

    /// Newest first: two prompts (one still transcribing), a prompt that also has a user tag,
    /// a tagged and an untagged dictation.
    fn prompts_fixture() -> (Vec<Dictation>, Vec<TagUse>) {
        let list = vec![
            tagged("p2", State::Transcribing, "", &[tags::PROMPT]),
            tagged("p1", State::Done, "fix the bank import", &[tags::PROMPT]),
            tagged(
                "w",
                State::Done,
                "write the bank report",
                &["t1", tags::PROMPT],
            ),
            tagged("t", State::Done, "Call the bank", &["t1"]),
            tagged("u", State::Done, "Buy milk", &[]),
        ];
        let tags = vec![
            tag_use(tags::PROMPT, tags::PROMPT_NAME, 3),
            tag_use("t1", "work", 2),
        ];
        (list, tags)
    }

    fn prompt_chip() -> ChipId {
        ChipId::Tag(tags::PROMPT.into())
    }

    #[test]
    fn prompts_are_hidden_until_their_chip_is_picked() {
        let (list, tags) = prompts_fixture();
        let none = Narrow::default();
        assert_eq!(ids(&list, &shown(&list, &tags, &none)), ["t", "u"]);
        assert_eq!(hidden_prompts(&list, &tags, &none), 3);
        let mut on = Narrow::default();
        on.toggle(&prompt_chip());
        assert!(on.prompts());
        assert_eq!(
            ids(&list, &shown(&list, &tags, &on)),
            ["p2", "p1", "w"],
            "only the prompts, a transcribing one too"
        );
        assert_eq!(hidden_prompts(&list, &tags, &on), 0);
        on.toggle(&prompt_chip());
        assert_eq!(on, Narrow::default(), "a second click hides them again");
        assert_eq!(ids(&list, &shown(&list, &tags, &on)), ["t", "u"]);
    }

    #[test]
    fn the_prompt_chip_combines_with_tags_and_the_search_like_any_tag() {
        let (list, tags) = prompts_fixture();
        let work = narrow("", &["t1"], false);
        assert_eq!(
            ids(&list, &shown(&list, &tags, &work)),
            ["t"],
            "a user tag alone still hides its prompts"
        );
        assert_eq!(hidden_prompts(&list, &tags, &work), 1);
        let both = narrow("", &["t1", tags::PROMPT], false);
        assert_eq!(
            ids(&list, &shown(&list, &tags, &both)),
            ["w"],
            "every picked tag"
        );
        let bank = narrow("bank", &[], false);
        assert_eq!(ids(&list, &shown(&list, &tags, &bank)), ["t"]);
        assert_eq!(
            hidden_prompts(&list, &tags, &bank),
            2,
            "the search's prompts are hidden"
        );
        let bank_prompts = narrow("bank", &[tags::PROMPT], false);
        assert_eq!(ids(&list, &shown(&list, &tags, &bank_prompts)), ["p1", "w"]);
        assert_eq!(
            ids(
                &list,
                &shown(&list, &tags, &narrow("prompt", &[tags::PROMPT], false))
            ),
            ["p2", "p1", "w"],
            "the search finds the tag by its shown name"
        );
        assert!(shown(&list, &tags, &narrow("milk", &[tags::PROMPT], false)).is_empty());
        assert_eq!(hidden_prompts(&list, &tags, &narrow("milk", &[], false)), 0);
        let mut picked = Narrow::default();
        picked.toggle(&prompt_chip());
        picked.toggle(&ChipId::Untagged);
        assert!(
            !picked.prompts() && picked.untagged,
            "Untagged unpicks Prompt as it does every tag"
        );
        assert_eq!(ids(&list, &shown(&list, &tags, &picked)), ["u"]);
    }

    #[test]
    fn a_list_of_only_prompts_shows_nothing_and_says_how_many_are_hidden() {
        let (list, tags) = prompts_fixture();
        let only: Vec<Dictation> = list.into_iter().filter(is_prompt).collect();
        assert!(shown(&only, &tags, &Narrow::default()).is_empty());
        assert_eq!(hidden_prompts(&only, &tags, &Narrow::default()), 3);
        assert_eq!(
            hidden_prompts(&only, &tags, &narrow("zebra", &[], false)),
            0,
            "nothing found even with the prompts: no hint"
        );
        assert_eq!(hidden_prompts(&[], &tags, &Narrow::default()), 0);
    }

    #[test]
    fn no_prompt_hides_nothing_and_shows_no_prompt_chip() {
        let (list, _) = listed_fixture();
        let mut tags = listed_fixture().1;
        tags.push(tag_use(tags::PROMPT, tags::PROMPT_NAME, 0));
        assert_eq!(
            ids(&list, &shown(&list, &tags, &Narrow::default())),
            ["e", "d", "c", "b", "a"]
        );
        assert_eq!(hidden_prompts(&list, &tags, &Narrow::default()), 0);
        assert!(
            chips(&tags, 2, &Narrow::default())
                .iter()
                .all(|c| !c.system)
        );
        let alone = [tag_use(tags::PROMPT, tags::PROMPT_NAME, 0)];
        assert!(!has_chips(&alone), "only the built-in tag, unused");
        assert!(chips(&alone, 5, &Narrow::default()).is_empty());
        assert!(has_chips(&[tag_use(tags::PROMPT, tags::PROMPT_NAME, 1)]));
        assert!(has_chips(&[tag_use("t1", "work", 0)]));
        assert!(!has_chips(&[]));
    }

    #[test]
    fn the_prompt_chip_comes_last_named_in_the_apps_language() {
        let (_, tags) = prompts_fixture();
        let row = chips(&tags, 1, &Narrow::default());
        let seen: Vec<(ChipId, &str, usize, bool, bool)> = row
            .iter()
            .map(|c| (c.id.clone(), c.name.as_str(), c.count, c.selected, c.system))
            .collect();
        assert_eq!(
            seen,
            [
                (ChipId::Tag("t1".into()), "work", 2, false, false),
                (ChipId::Untagged, "Untagged", 1, false, false),
                (prompt_chip(), "Prompt", 3, false, true),
            ],
            "after Untagged, whatever its use count"
        );
        let only_prompts = [tag_use(tags::PROMPT, tags::PROMPT_NAME, 4)];
        let row = chips(&only_prompts, 2, &Narrow::default());
        assert_eq!(
            row.iter().map(|c| c.id.clone()).collect::<Vec<_>>(),
            [prompt_chip()],
            "no user tag: no Untagged"
        );
        let picked_unused = chips(
            &[tag_use(tags::PROMPT, tags::PROMPT_NAME, 0)],
            0,
            &narrow("", &[tags::PROMPT], false),
        );
        assert_eq!(picked_unused.len(), 1, "picked stays to be unpicked");
        assert!(picked_unused[0].selected && picked_unused[0].system);
    }

    #[test]
    fn delete_all_counts_only_finished_prompts() {
        let (list, _) = prompts_fixture();
        assert_eq!(deletable_prompts(&list), 2, "the transcribing one stays");
        let mut failed = tagged("f", State::Failed, "", &[tags::PROMPT]);
        failed.error = Some("x".into());
        assert_eq!(deletable_prompts(&[failed]), 0);
        assert_eq!(deletable_prompts(&[]), 0);
        assert_eq!(
            deletable_prompts(&[tagged("t", State::Done, "a", &["t1"])]),
            0
        );
    }

    #[test]
    fn delete_all_asks_once_and_a_cancel_offers_it_again() {
        assert_eq!(prompt_action(0, false), PromptAction::None);
        assert_eq!(
            prompt_action(0, true),
            PromptAction::None,
            "nothing left to ask about"
        );
        assert_eq!(prompt_action(2, false), PromptAction::Offer(2));
        assert_eq!(prompt_action(2, true), PromptAction::Confirm(2));
        assert_eq!(
            prompt_action(1, false),
            PromptAction::Offer(1),
            "after Cancel"
        );
    }

    #[test]
    fn the_built_in_tag_is_first_in_the_popovers_and_shown_by_its_translated_name() {
        let (list, tags) = prompts_fixture();
        let order: Vec<String> = system_first(&tags).into_iter().map(|u| u.tag.id).collect();
        assert_eq!(order, [tags::PROMPT, "t1"]);
        let mut later = tags.clone();
        later.reverse();
        assert_eq!(
            system_first(&later)[0].tag.id,
            tags::PROMPT,
            "whatever its place"
        );
        assert_eq!(system_first(&[]), []);
        let ticks: Vec<(String, bool)> = checklist(&later, &list[3])
            .into_iter()
            .map(|(tag, on)| (tag.id, on))
            .collect();
        assert_eq!(
            ticks,
            [(tags::PROMPT, false), ("t1", true)].map(|(id, on)| (id.to_string(), on))
        );
        let names: Vec<(String, bool)> = row_tags(&tags, &list[2])
            .into_iter()
            .map(|tag| (tag.name.clone(), tag.is_system()))
            .collect();
        assert_eq!(
            names,
            [
                ("work".to_string(), false),
                (t!("dictation.tags.prompt"), true)
            ]
        );
        assert_eq!(tag_name(&tags[1].tag), "work");
        assert_eq!(name_to_add(" prompt ").as_deref(), Ok(tags::PROMPT_NAME));
        assert_eq!(name_to_add("prompts").as_deref(), Ok("prompts"));
    }

    #[test]
    fn names_are_cleaned_and_a_rename_refuses_another_tags_name() {
        let (_, tags) = listed_fixture();
        assert_eq!(name_to_add("  new   tag ").unwrap(), "new tag");
        assert_eq!(
            name_to_add("IDEAS").unwrap(),
            "IDEAS",
            "the service adds the existing tag"
        );
        assert_eq!(name_to_add(" \n "), Err(NameError::Empty));
        assert_eq!(
            name_to_add(&"x".repeat(tags::MAX_CHARS + 1)),
            Err(NameError::TooLong)
        );
        assert!(name_to_add(&"ж".repeat(tags::MAX_CHARS)).is_ok());
        assert_eq!(
            name_to_rename(&tags, "t1", "IDEAS"),
            Err(NameError::Taken("ideas".into()))
        );
        assert_eq!(
            name_to_rename(&tags, "t1", "работа").unwrap(),
            "работа",
            "its own name in another case"
        );
        assert_eq!(name_to_rename(&tags, "t1", ""), Err(NameError::Empty));
        assert_eq!(name_to_rename(&[], "t1", " job ").unwrap(), "job");
    }

    #[test]
    fn a_click_opens_a_row_closes_it_again_and_moves_to_another() {
        let (list, _) = listed_fixture();
        let [e, d, c, _, a] = [0, 1, 2, 3, 4].map(|n| &list[n]);
        let opened = click_open(None, d);
        assert_eq!(opened.as_deref(), Some("d"));
        assert_eq!(click_open(opened.as_deref(), d), None, "again: closed");
        assert_eq!(
            click_open(Some("d"), c).as_deref(),
            Some("c"),
            "one open at a time"
        );
        assert_eq!(
            click_open(Some("d"), e).as_deref(),
            Some("d"),
            "a row without words changes nothing"
        );
        assert_eq!(click_open(None, a), None, "failed without words");
        assert_eq!(
            click_open(Some("gone"), c).as_deref(),
            Some("c"),
            "an open id no row has any more"
        );
    }

    #[test]
    fn only_a_row_with_words_opens_whatever_its_state() {
        let opens = |state, text| expandable(&dictation_in(state, text));
        assert!(opens(State::Done, "Hello"));
        assert!(
            opens(State::Transcribing, "So far"),
            "the words decoded so far"
        );
        assert!(opens(State::Failed, "Half a sentence"));
        for state in [
            State::Recording,
            State::Pending,
            State::Transcribing,
            State::Failed,
            State::Done,
        ] {
            assert!(!opens(state, ""), "{state:?} without words");
            assert!(!opens(state, " \n\t "), "{state:?} with white space only");
        }
    }

    #[test]
    fn the_open_row_is_forgotten_when_deleted_or_left_without_words_but_not_when_hidden() {
        let (mut list, tags) = listed_fixture();
        let open = Some("d".to_string());
        assert_eq!(still_open(open.clone(), &list), open);
        assert_eq!(still_open(None, &list), None);
        let hidden = shown(&list, &tags, &narrow("bank", &[], false));
        assert_eq!(ids(&list, &hidden), ["c"], "d is filtered out");
        assert_eq!(
            still_open(open.clone(), &list),
            open,
            "kept while hidden, open again when shown"
        );
        let mut deleted = list.clone();
        deleted.retain(|d| d.id != "d");
        assert_eq!(still_open(open.clone(), &deleted), None, "deleted");
        assert_eq!(still_open(open.clone(), &[]), None, "the list emptied");
        list[1].text = "  ".into();
        assert_eq!(still_open(open, &list), None, "no words any more");
    }

    #[test]
    fn an_open_row_shows_its_whole_text_with_the_searchs_words_marked() {
        let long = format!(
            "Start.\n\n{} needle {} end",
            "a ".repeat(200),
            "b ".repeat(200)
        );
        let d = dictation_in(State::Done, &format!("  {long}\n"));
        let (text, ranges) = full_text(&d, "");
        assert_eq!(text, long, "whole, line breaks kept, ends trimmed");
        assert!(
            text.chars().count() > PREVIEW_CHARS,
            "more than the preview"
        );
        assert!(ranges.is_empty(), "no search: nothing marked");
        let (text, ranges) = full_text(&d, "  NEEDLE start ");
        let marked: Vec<&str> = ranges.iter().map(|r| &text[r.clone()]).collect();
        assert_eq!(marked, ["Start", "needle"]);
        let cyrillic = dictation_in(State::Done, "Привет, Мир");
        let (text, ranges) = full_text(&cyrillic, "мир");
        assert_eq!(&text[ranges[0].clone()], "Мир");
        assert!(full_text(&dictation_in(State::Done, ""), "x").1.is_empty());
    }

    #[test]
    fn matches_merge_overlaps_and_survive_case_changes_in_length() {
        assert_eq!(matches("a bank, a Bank", "BANK"), [2..6, 10..14]);
        assert_eq!(matches("banana", "ana nan"), vec![1..5], "overlaps merged");
        assert_eq!(matches("banana", "an"), vec![1..5], "touching ones too");
        assert!(matches("banana", "").is_empty());
        assert!(matches("", "x").is_empty());
        let text = "İstanbul ist";
        let found = matches(text, "ist");
        assert_eq!(&text[found[found.len() - 1].clone()], "ist");
        assert!(
            found
                .iter()
                .all(|r| text.is_char_boundary(r.start) && text.is_char_boundary(r.end))
        );
    }

    #[test]
    fn an_edited_dictation_is_marked_on_its_row() {
        let mut d = dictation_in(State::Done, "Fixed by hand.");
        assert!(!view(d.clone()).edited, "the recognized text");
        d.edited_at = Some(1);
        assert!(view(d).edited);
    }

    #[test]
    fn only_a_finished_dictation_can_be_edited() {
        assert!(can_edit(&dictation_in(State::Done, "Hello")));
        assert!(
            can_edit(&dictation_in(State::Done, "")),
            "the service allows it; such a row has nothing to open"
        );
        for state in [
            State::Recording,
            State::Pending,
            State::Transcribing,
            State::Failed,
        ] {
            assert!(!can_edit(&dictation_in(state, "Half")), "{state:?}");
        }
    }

    #[test]
    fn only_a_finished_dictation_with_its_audio_continues_and_only_when_all_is_quiet() {
        let mut done = dictation_in(State::Done, "Hello");
        done.audio = Audio::Kept;
        assert!(can_continue(&done, false, false, false));
        assert!(
            !can_continue(&done, true, false, false),
            "something records"
        );
        assert!(!can_continue(&done, false, true, false), "a review is open");
        assert!(
            !can_continue(&done, false, false, true),
            "an action works on it"
        );
        assert!(!can_continue(&done, true, true, true));
        for state in [
            State::Recording,
            State::Pending,
            State::Transcribing,
            State::Failed,
        ] {
            let mut d = dictation_in(state, "Half");
            d.audio = Audio::Kept;
            assert!(!can_continue(&d, false, false, false), "{state:?}");
        }
        done.audio = Audio::Expired;
        assert!(!can_continue(&done, false, false, false), "no audio");
    }

    #[test]
    fn save_refuses_an_empty_text_closes_on_the_same_and_sends_a_change_trimmed() {
        let original = "Call the bank.";
        assert_eq!(save_edit(original, ""), Save::Empty);
        assert_eq!(
            save_edit(original, " \n\t "),
            Save::Empty,
            "white space only"
        );
        assert_eq!(save_edit(original, original), Save::Unchanged);
        assert_eq!(
            save_edit(original, "  Call the bank.\n"),
            Save::Unchanged,
            "the ends do not count"
        );
        assert_eq!(
            save_edit("  Call the bank.\n", "Call the bank."),
            Save::Unchanged,
            "nor the original's"
        );
        assert_eq!(
            save_edit(original, " Call the bank today.\n"),
            Save::Send("Call the bank today.".into())
        );
        assert_eq!(
            save_edit(original, "call the bank."),
            Save::Send("call the bank.".into()),
            "case is a change"
        );
        assert_eq!(
            save_edit(original, "Call the\nbank."),
            Save::Send("Call the\nbank.".into()),
            "inner line breaks are kept"
        );
        assert!(!edit_changed(original, " Call the bank. "));
        assert!(edit_changed(original, ""), "emptied is a change");
        assert!(edit_changed(original, "Call"));
    }

    #[test]
    fn an_editor_with_changes_keeps_its_row_open_and_one_without_goes_quietly() {
        let (mut list, _) = listed_fixture();
        let c = list[2].clone();
        assert_eq!(
            click_open_editing(Some("d"), &c, false).as_deref(),
            Some("c"),
            "no changes: the click moves as always"
        );
        assert_eq!(click_open_editing(Some("d"), &list[1], false), None);
        assert_eq!(
            click_open_editing(Some("d"), &c, true).as_deref(),
            Some("d"),
            "changes: another row does not open"
        );
        assert_eq!(
            click_open_editing(Some("d"), &list[1], true).as_deref(),
            Some("d"),
            "nor does its own row close"
        );
        assert!(
            keeps_editor("d", Some("d"), false, &list),
            "open, unchanged"
        );
        assert!(keeps_editor("d", Some("d"), true, &list), "open, changed");
        assert!(
            !keeps_editor("d", Some("c"), false, &list),
            "another row opened: unchanged goes"
        );
        assert!(!keeps_editor("d", None, false, &list), "collapsed: goes");
        assert!(
            keeps_editor("d", None, true, &list),
            "changes outlive a lost open row"
        );
        let mut deleted = list.clone();
        deleted.retain(|d| d.id != "d");
        assert!(
            !keeps_editor("d", Some("d"), true, &deleted),
            "deleted: nothing to save into"
        );
        list[1].state = State::Transcribing;
        assert!(
            !keeps_editor("d", Some("d"), true, &list),
            "transcribed again: not editable"
        );
    }

    fn with_audio(audio: Audio) -> Dictation {
        let mut d = dictation_in(State::Done, "Hello");
        d.id = "x".into();
        d.duration_ms = 23_400;
        d.audio = audio;
        d
    }

    fn playing(id: &str, duration_ms: u64) -> Playing {
        Playing {
            id: id.into(),
            duration_ms,
        }
    }

    #[test]
    fn the_player_follows_the_audio_the_playback_and_a_recording() {
        let kept = with_audio(Audio::Kept);
        let idle = Player::Controls {
            playing: false,
            can_play: true,
            at_ms: 0,
            duration_ms: 23_400,
        };
        assert_eq!(player(&kept, None, None, false), idle);
        assert_eq!(
            player(&kept, None, None, true),
            Player::Controls {
                playing: false,
                can_play: false,
                at_ms: 0,
                duration_ms: 23_400,
            },
            "a recording disables Play"
        );
        assert_eq!(
            player(
                &kept,
                Some(&playing("other", 5_000)),
                Some(Duration::from_secs(3)),
                false
            ),
            idle,
            "another row plays: this one is at rest"
        );
        assert_eq!(
            player(
                &kept,
                Some(&playing("x", 23_000)),
                Some(Duration::from_millis(7_250)),
                false
            ),
            Player::Controls {
                playing: true,
                can_play: true,
                at_ms: 7_250,
                duration_ms: 23_000,
            },
            "the file's length while it plays"
        );
        assert_eq!(
            player(&kept, Some(&playing("x", 23_000)), None, false),
            Player::Controls {
                playing: true,
                can_play: true,
                at_ms: 0,
                duration_ms: 23_000,
            },
            "no position yet: at the start"
        );
        let past = player(
            &kept,
            Some(&playing("x", 23_000)),
            Some(Duration::from_secs(30)),
            false,
        );
        assert!(
            matches!(past, Player::Controls { at_ms: 23_000, .. }),
            "{past:?}"
        );
        let gone = with_audio(Audio::Expired);
        assert_eq!(player(&gone, None, None, false), Player::Gone);
        assert_eq!(
            player(&gone, None, None, true),
            Player::Gone,
            "no dead button"
        );
        assert_eq!(
            player(&gone, Some(&playing("x", 1_000)), None, false),
            Player::Gone
        );
    }

    #[test]
    fn the_bar_fills_by_the_position_and_stays_in_range() {
        assert_eq!(progress(0, 20_000), 0.0);
        assert_eq!(progress(5_000, 20_000), 0.25);
        assert_eq!(progress(20_000, 20_000), 1.0);
        assert_eq!(progress(25_000, 20_000), 1.0, "past the end: full");
        assert_eq!(progress(0, 0), 0.0, "no length");
        assert_eq!(progress(5, 0), 0.0);
    }

    #[test]
    fn a_click_on_the_bar_seeks_within_the_recording() {
        assert_eq!(seek_ms(0.0, 200.0, 20_000), Some(0), "the start");
        assert_eq!(seek_ms(100.0, 200.0, 20_000), Some(10_000), "the middle");
        assert_eq!(seek_ms(50.0, 200.0, 20_000), Some(5_000));
        assert_eq!(
            seek_ms(200.0, 200.0, 20_000),
            Some(19_999),
            "the end: its last millisecond"
        );
        assert_eq!(seek_ms(199.9, 200.0, 1), Some(0), "one millisecond long");
        assert_eq!(seek_ms(-0.5, 200.0, 20_000), None, "left of the bar");
        assert_eq!(seek_ms(200.5, 200.0, 20_000), None, "right of the bar");
        assert_eq!(seek_ms(100.0, 200.0, 0), None, "no length");
        assert_eq!(seek_ms(0.0, 0.0, 20_000), None, "a bar not laid out");
        assert_eq!(seek_ms(f32::NAN, 200.0, 20_000), None);
        assert_eq!(seek_ms(10.0, f32::NAN, 20_000), None);
    }

    #[test]
    fn the_players_time_reads_position_and_length() {
        assert_eq!(play_time(0, 0), "0:00 / 0:00");
        assert_eq!(play_time(0, 23_400), "0:00 / 0:23");
        assert_eq!(play_time(7_999, 23_400), "0:07 / 0:23", "rounded down");
        assert_eq!(play_time(59_999, 60_000), "0:59 / 1:00");
        assert_eq!(play_time(60_000, 61_000), "1:00 / 1:01");
        assert_eq!(play_time(3_725_000, 3_900_000), "1:02:05 / 1:05:00");
        assert_eq!(play_time(30_000, 23_400), "0:23 / 0:23", "past the end");
    }

    #[test]
    fn playback_stops_only_when_its_row_stops_being_shown_open_here() {
        let x = Some("x");
        assert!(stops_playback(x, x, None), "collapsed or hidden");
        assert!(stops_playback(x, x, Some("y")), "another row opened");
        assert!(!stops_playback(x, x, x), "still shown open");
        assert!(!stops_playback(None, x, None), "nothing plays");
        assert!(
            !stops_playback(x, Some("y"), None),
            "another row closed: not the one that plays"
        );
        assert!(
            !stops_playback(x, None, None),
            "never shown open here: another view's or an agent's"
        );
        assert!(!stops_playback(x, None, x), "opened now");
    }

    #[test]
    fn the_open_row_is_shown_while_the_search_and_chips_keep_it() {
        let (listed, tags) = listed_fixture();
        let all = shown(&listed, &tags, &Narrow::default());
        let open = |id: &str, rows: &[Shown]| shown_open(Some(id), rows, &listed);
        assert_eq!(open("e", &all), Some("e".into()), "first row");
        assert_eq!(open("a", &all), Some("a".into()), "last row");
        let narrow = Narrow {
            query: "bank".into(),
            ..Narrow::default()
        };
        let searched = shown(&listed, &tags, &narrow);
        assert_eq!(
            open("c", &searched),
            Some("c".into()),
            "found by the search"
        );
        assert_eq!(open("d", &searched), None, "hidden by the search");
        let mut narrow = Narrow::default();
        narrow.toggle(&ChipId::Tag("t1".into()));
        let picked = shown(&listed, &tags, &narrow);
        assert_eq!(open("b", &picked), Some("b".into()), "has the chip's tag");
        assert_eq!(open("c", &picked), None, "hidden by the chip");
        assert_eq!(shown_open(None, &all, &listed), None, "nothing open");
        assert_eq!(open("gone", &all), None, "not listed");
        let x = Some("d");
        assert!(stops_playback(x, x, open("d", &searched).as_deref()));
        assert!(!stops_playback(x, x, open("d", &all).as_deref()));
    }

    fn at_day(rows: &[usize]) -> Vec<Shown> {
        rows.iter()
            .map(|&index| Shown {
                index,
                snippet: None,
            })
            .collect()
    }

    fn date(day: i64) -> Day {
        Day::Date {
            year: 2026,
            month: 1,
            day,
        }
    }

    #[test]
    fn row_kinds_put_each_day_header_before_its_rows() {
        use RowKind::{Day as D, Row as R};
        assert!(row_kinds(&[], |_| Day::Today).is_empty());
        let one = at_day(&[0]);
        assert_eq!(row_kinds(&one, |_| Day::Today), [D(Day::Today), R(0)]);
        let three = at_day(&[0, 1, 2]);
        assert_eq!(
            row_kinds(&three, |_| Day::Yesterday),
            [D(Day::Yesterday), R(0), R(1), R(2)]
        );
        let day_of = |row: &Shown| match row.index {
            0 | 1 => Day::Today,
            2 => Day::Yesterday,
            _ => date(3),
        };
        let all = at_day(&[0, 1, 2, 3, 4]);
        assert_eq!(
            row_kinds(&all, day_of),
            [
                D(Day::Today),
                R(0),
                R(1),
                D(Day::Yesterday),
                R(2),
                D(date(3)),
                R(3),
                R(4)
            ]
        );
        let searched = at_day(&[1, 4]);
        assert_eq!(
            row_kinds(&searched, day_of),
            [D(Day::Today), R(0), D(date(3)), R(1)]
        );
        let boundary = at_day(&[1, 2]);
        assert_eq!(
            row_kinds(&boundary, day_of),
            [D(Day::Today), R(0), D(Day::Yesterday), R(1)]
        );
    }

    fn source(listed: &Rc<Vec<Dictation>>, tags: &Rc<Vec<TagUse>>, today: i64) -> ListSource {
        ListSource {
            listed: listed.clone(),
            tags: tags.clone(),
            narrow: Narrow::default(),
            today,
        }
    }

    #[test]
    fn a_listing_is_made_again_for_new_lists_a_new_narrowing_or_a_new_day() {
        let (listed, tags) = listed_fixture();
        let (listed, tags) = (Rc::new(listed), Rc::new(tags));
        let made = source(&listed, &tags, 10);
        assert!(made.same(&source(&listed, &tags, 10)));
        assert!(!made.same(&source(&listed, &tags, 11)), "midnight");
        let equal_copy = Rc::new(listed.as_ref().clone());
        assert!(!made.same(&source(&equal_copy, &tags, 10)), "new list");
        let new_tags = Rc::new(tags.as_ref().clone());
        assert!(!made.same(&source(&listed, &new_tags, 10)), "new tags");
        let mut searched = source(&listed, &tags, 10);
        searched.narrow.query = "x".into();
        assert!(!made.same(&searched), "search");
        let mut picked = source(&listed, &tags, 10);
        picked.narrow.toggle(&ChipId::Untagged);
        assert!(!made.same(&picked), "chip");
    }

    #[test]
    fn a_listing_maps_rows_to_items_past_the_headers() {
        let (listed, tags) = listed_fixture();
        let (listed, tags) = (Rc::new(listed), Rc::new(tags));
        let day_of = |d: &Dictation| {
            if ["e", "d"].contains(&d.id.as_str()) {
                Day::Today
            } else {
                Day::Yesterday
            }
        };
        let listing = Listing::new(source(&listed, &tags, 10), day_of);
        let ids: Vec<&str> = listing
            .shown
            .iter()
            .map(|row| listed[row.index].id.as_str())
            .collect();
        assert_eq!(ids, ["e", "d", "c", "b", "a"]);
        assert_eq!(
            listing.keys,
            [
                RowKey::Day(Day::Today),
                RowKey::Row("e".into()),
                RowKey::Row("d".into()),
                RowKey::Day(Day::Yesterday),
                RowKey::Row("c".into()),
                RowKey::Row("b".into()),
                RowKey::Row("a".into()),
            ]
        );
        assert_eq!(listing.kinds.len(), listing.keys.len());
        assert_eq!(listing.item_of("e"), Some(1));
        assert_eq!(listing.item_of("c"), Some(4));
        assert_eq!(listing.item_of("a"), Some(6));
        assert_eq!(listing.item_of("gone"), None);
        assert_eq!(listing.kinds[4], RowKind::Row(2));
        assert_eq!(listing.untagged, untagged(&listed, &tags));
        assert_eq!(
            listing.hidden_prompts,
            hidden_prompts(&listed, &tags, &Narrow::default())
        );

        let narrow = Narrow {
            query: "bank".into(),
            ..Narrow::default()
        };
        let searched = Listing::new(
            ListSource {
                narrow,
                ..source(&listed, &tags, 10)
            },
            day_of,
        );
        assert_eq!(
            searched.keys,
            [RowKey::Day(Day::Yesterday), RowKey::Row("c".into())]
        );
        assert!(searched.shown[0].snippet.is_some(), "search snippet kept");
        assert_eq!(searched.item_of("e"), None);

        let empty = Listing::new(source(&Rc::default(), &tags, 10), day_of);
        assert!(empty.kinds.is_empty() && empty.keys.is_empty() && empty.shown.is_empty());
    }

    fn pair(heard: &str, written: &str) -> Replacement {
        Replacement {
            heard: heard.into(),
            written: written.into(),
        }
    }

    fn offered(heard: &str, written: &str) -> Option<(String, String)> {
        Some((heard.into(), written.into()))
    }

    #[test]
    fn the_offer_is_a_new_or_changed_pair_never_a_removal_or_no_change() {
        let (before, after) = ("I use cloud code daily", "I use Claude Code daily");
        assert_eq!(
            replacement_offer(before, after, &[]),
            offered("cloud code", "Claude Code")
        );
        let same = [pair("other", "x"), pair("Cloud Code", "Claude Code")];
        assert_eq!(
            replacement_offer(before, after, &same),
            None,
            "known in another case with the same written"
        );
        let other = [pair("cloud code", "claude code")];
        assert_eq!(
            replacement_offer(before, after, &other),
            offered("cloud code", "Claude Code"),
            "known with another written: the offer replaces it"
        );
        let removing = [pair("cloud code", "")];
        assert_eq!(
            replacement_offer(before, after, &removing),
            offered("cloud code", "Claude Code"),
            "known as a removal"
        );
        assert_eq!(
            replacement_offer("well um okay", "well okay", &[]),
            None,
            "a deleted word is not offered"
        );
        assert_eq!(replacement_offer(before, before, &[]), None, "no change");
        assert_eq!(
            replacement_offer(before, "I use cloud code daily ", &[]),
            None,
            "only spacing changed"
        );
        assert_eq!(
            replacement_offer("a b c d e f", "x y z w v u", &[]),
            None,
            "past the words a pair learns"
        );
    }

    #[test]
    fn the_offer_holds_only_pairs_the_service_takes() {
        let heard = |chars: usize| {
            let word = "q".repeat(chars - 3 * 15 - 3);
            format!("{0} {0} {0} {word}", "w".repeat(15))
        };
        let at_most = heard(replacements::MAX_HEARD_CHARS);
        assert_eq!(at_most.chars().count(), replacements::MAX_HEARD_CHARS);
        assert_eq!(
            replacement_offer(&format!("say {at_most} now"), "say Claude now", &[]),
            offered(&at_most, "Claude")
        );
        let past = heard(replacements::MAX_HEARD_CHARS + 1);
        assert_eq!(
            replacement_offer(&format!("say {past} now"), "say Claude now", &[]),
            None
        );
    }

    #[test]
    fn a_known_pair_matches_its_heard_words_in_any_case_and_spacing_and_its_written_exactly() {
        let known = [pair("cloud code", "Claude Code")];
        assert!(writes_so(&known, " CLOUD   code ", "Claude Code"));
        assert!(!writes_so(&known, "cloud code", "Claude code"));
        assert!(!writes_so(&known, "cloud", "Claude Code"));
        assert!(!writes_so(&[], "cloud code", "Claude Code"));
    }

    #[test]
    fn a_pair_an_enabled_built_in_writes_so_is_not_offered() {
        let (before, after) = ("пишу в клод кот", "пишу в Claude Code");
        let offer = |mine: &[Replacement], on: bool, off: &[String]| {
            replacement_offer(before, after, &known_replacements(mine, on, off))
        };
        assert_eq!(offer(&[], true, &[]), None, "the built-in writes it so");
        assert_eq!(
            offer(&[], false, &[]),
            offered("клод кот", "Claude Code"),
            "built-ins off"
        );
        let off = ["клод кот".to_string()];
        assert_eq!(
            offer(&[], true, &off),
            offered("клод кот", "Claude Code"),
            "that one switched off"
        );
        let mine = [pair("Клод Кот", "a cat")];
        assert_eq!(
            offer(&mine, true, &[]),
            offered("клод кот", "Claude Code"),
            "the user's own pair writes it otherwise"
        );
        let known = known_replacements(&mine, true, &[]);
        assert_eq!(known[0], mine[0], "the user's first");
        assert_eq!(known.len(), builtin::all().len(), "the overridden one once");
        assert_eq!(
            replacement_offer("на cloudcode", "на Claude Code", &known),
            None,
            "another built-in still applies"
        );
    }

    #[test]
    fn a_taught_pair_is_named_while_the_users_list_has_it_as_taught() {
        let learned = [pair("тулкраб", "Toolcrab"), pair("гитхап", "GitHub")];
        let mine = [pair("гитхап", "GitHub"), pair("ТУЛКРАБ", "Toolcrab")];
        assert_eq!(
            learned_lines(&learned, &mine),
            learned,
            "in the dictation's order, the heard words in any case"
        );
        assert_eq!(
            learned_lines(&learned, &mine[..1]),
            [pair("гитхап", "GitHub")],
            "one removed in Settings"
        );
        let changed = [pair("гитхап", "Github"), pair("тулкраб", "Toolcrab")];
        assert_eq!(
            learned_lines(&learned, &changed),
            [pair("тулкраб", "Toolcrab")],
            "its written changed by the user"
        );
        assert!(learned_lines(&learned, &[]).is_empty());
        assert!(learned_lines(&[], &mine).is_empty());
    }

    #[test]
    fn a_replacement_line_says_a_removal_in_words() {
        assert_eq!(
            replacement_label(&pair("cloud code", "Claude Code")),
            "cloud code → Claude Code"
        );
        assert_eq!(
            replacement_label(&pair("um", "")),
            format!("um → {}", t!(REPLACEMENT_REMOVED))
        );
        assert_ne!(t!(REPLACEMENT_REMOVED), REPLACEMENT_REMOVED);
    }

    #[test]
    fn the_add_row_cleans_its_pair_or_says_why_in_the_users_language() {
        use replacements::{EntryError, MAX_HEARD_CHARS, MAX_WRITTEN_CHARS};
        assert_eq!(
            replacement_to_add("en", "  cloud \t code ", " Claude Code "),
            Ok(pair("cloud code", "Claude Code"))
        );
        assert_eq!(
            replacement_to_add("en", "um", "  "),
            Ok(pair("um", "")),
            "an empty written removes the words"
        );
        let refused = |heard: &str, written: &str, error: EntryError| {
            let text = replacement_to_add("ru", heard, written).unwrap_err();
            assert_eq!(text, replacement_refusal("ru", &error));
            assert_ne!(text, replacement_refusal("en", &error), "translated");
            text
        };
        refused(" \n ", "Claude", EntryError::Empty);
        let long = refused(
            &"ж".repeat(MAX_HEARD_CHARS + 1),
            "x",
            EntryError::HeardTooLong,
        );
        assert!(long.contains(&MAX_HEARD_CHARS.to_string()), "{long}");
        assert!(replacement_to_add("en", &"ж".repeat(MAX_HEARD_CHARS), "x").is_ok());
        let long = refused(
            "x",
            &"ж".repeat(MAX_WRITTEN_CHARS + 1),
            EntryError::WrittenTooLong,
        );
        assert!(long.contains(&MAX_WRITTEN_CHARS.to_string()), "{long}");
        assert!(replacement_to_add("en", "x", &"ж".repeat(MAX_WRITTEN_CHARS)).is_ok());
        refused(" cloud  code", "cloud code", EntryError::Same);
        assert!(
            replacement_to_add("en", "cloud code", "Cloud Code").is_ok(),
            "another case is a change"
        );
    }

    #[test]
    fn the_advice_names_the_suggested_model_only_when_another_is_chosen() {
        use toolcrab_speech::models::{SMALL_Q5, TURBO_Q5};
        assert_eq!(
            advice(TURBO_Q5, Suggestion::Use(TURBO_Q5)),
            Advice::Fits { light: false }
        );
        assert_eq!(
            advice(SMALL_Q5, Suggestion::Light(SMALL_Q5)),
            Advice::Fits { light: true }
        );
        assert_eq!(
            advice(SMALL_Q5, Suggestion::Use(TURBO_Q5)),
            Advice::Switch {
                id: TURBO_Q5,
                light: false
            }
        );
        assert_eq!(
            advice("turbo", Suggestion::Use(TURBO_Q5)),
            Advice::Switch {
                id: TURBO_Q5,
                light: false
            },
            "the full turbo is not the quantized one"
        );
        assert_eq!(
            advice(TURBO_Q5, Suggestion::Light(SMALL_Q5)),
            Advice::Switch {
                id: SMALL_Q5,
                light: true
            }
        );
        assert_eq!(
            advice("", Suggestion::Light(SMALL_Q5)),
            Advice::Switch {
                id: SMALL_Q5,
                light: true
            }
        );
        for chosen in [TURBO_Q5, "turbo", SMALL_Q5, ""] {
            assert_eq!(
                advice(chosen, Suggestion::NotRecommended),
                Advice::Slow,
                "{chosen}"
            );
        }
    }

    #[test]
    fn the_chosen_model_is_never_removable() {
        use toolcrab_speech::models::{SMALL_Q5, TURBO_Q5};
        assert_eq!(removable(&[], TURBO_Q5), Vec::<&str>::new());
        assert_eq!(removable(&[TURBO_Q5], TURBO_Q5), Vec::<&str>::new());
        assert_eq!(removable(&[TURBO_Q5], SMALL_Q5), [TURBO_Q5]);
        assert_eq!(
            removable(&[TURBO_Q5, "turbo", SMALL_Q5], "turbo"),
            [TURBO_Q5, SMALL_Q5],
            "the order is kept"
        );
        assert_eq!(
            removable(&[TURBO_Q5, "turbo", SMALL_Q5], "other"),
            [TURBO_Q5, "turbo", SMALL_Q5]
        );
    }

    mod row_actions {
        use super::super::*;
        use crate::service::actions::{CLEAN_UP, SUMMARIZE};
        use crate::service::testing::in_state;
        use crate::service::{ActionFailure, RewriteError, RewriterState, Running, Version};
        use crate::ui::panel_actions::{ActionsState, Named, UndoButton};

        fn done(id: &str, text: &str) -> Dictation {
            let mut d = in_state(State::Done);
            d.id = id.into();
            d.text = text.into();
            d
        }

        fn state(rewriter: RewriterState) -> ActionsState {
            ActionsState {
                actions: [CLEAN_UP, SUMMARIZE]
                    .map(|id| Named {
                        id: id.into(),
                        name: id.into(),
                        builtin: true,
                    })
                    .into(),
                rewriter,
                ..ActionsState::default()
            }
        }

        fn running(on: &str, partial: &str) -> Running {
            Running {
                id: on.into(),
                action: CLEAN_UP.into(),
                partial: partial.into(),
                chain_left: 0,
                cancelling: false,
            }
        }

        fn version(text: &str, action: Option<&str>, at: u64) -> Version {
            Version {
                text: text.into(),
                edited_at: None,
                lang: None,
                action: action.map(Into::into),
                at,
            }
        }

        fn of(state: &ActionsState, d: &Dictation, editor: Option<&str>) -> Option<RowActions> {
            let actions = ReviewActions::of_dictation(state, &d.id, Some(d));
            row_actions(d, &actions, editor, 2)
        }

        fn enabled(row: &RowActions) -> bool {
            match &row.left {
                Left::Actions { enabled, .. } => *enabled,
                other => panic!("{other:?}"),
            }
        }

        fn undo(row: &RowActions) -> Option<UndoButton> {
            match &row.left {
                Left::Actions { undo, .. } => undo.clone(),
                other => panic!("{other:?}"),
            }
        }

        #[test]
        fn only_a_finished_dictation_takes_text_actions() {
            let ready = state(RewriterState::Ready);
            for s in [
                State::Recording,
                State::Pending,
                State::Transcribing,
                State::Failed,
            ] {
                let mut d = in_state(s);
                d.text = "words".into();
                assert_eq!(of(&ready, &d, None), None, "{s:?}");
            }
            let row = of(&ready, &done("d", "words"), None).unwrap();
            assert_eq!(
                row,
                RowActions {
                    left: Left::Actions {
                        shown: 2,
                        more: false,
                        translate: false,
                        enabled: true,
                        undo: None
                    },
                    line: None,
                    shows: FieldShows::Field,
                    locked: false,
                }
            );
        }

        #[test]
        fn an_action_runs_on_the_editors_text_while_it_is_open_else_on_the_saved_one() {
            let ready = state(RewriterState::Ready);
            let d = done("d", "saved words");
            assert!(enabled(&of(&ready, &d, None).unwrap()), "editor closed");
            assert!(
                enabled(&of(&ready, &d, Some("typed")).unwrap()),
                "editor open"
            );
            assert!(
                !enabled(&of(&ready, &d, Some("  ")).unwrap()),
                "an emptied editor: nothing to run on"
            );
            assert!(
                enabled(&of(&ready, &done("d", "x"), None).unwrap()),
                "one letter"
            );
            let typed = panel_actions::run_command("d", CLEAN_UP, Some("typed"));
            assert_eq!(
                typed.args,
                json!({ "id": "d", "actions": [CLEAN_UP], "text": "typed" }),
                "the typed text is saved first"
            );
            let saved = panel_actions::run_command("d", CLEAN_UP, None);
            assert_eq!(saved.args, json!({ "id": "d", "actions": [CLEAN_UP] }));
        }

        #[test]
        fn an_action_on_this_dictation_is_cancel_and_its_answer_in_place_of_the_text() {
            let mut busy = state(RewriterState::Ready);
            busy.running = Some(running("d", ""));
            let d = done("d", "words");
            let row = of(&busy, &d, Some("typed")).unwrap();
            assert!(matches!(row.left, Left::Running { .. }));
            assert_eq!(row.shows, FieldShows::Waiting, "until the answer starts");
            assert!(row.locked, "no edit, save or copy meanwhile");
            assert_eq!(row.line, None);
            busy.running = Some(running("d", "Wor"));
            let row = of(&busy, &d, None).unwrap();
            assert_eq!(row.shows, FieldShows::Answer("Wor".into()));
        }

        #[test]
        fn an_action_on_another_dictation_holds_the_buttons_here_but_not_undo() {
            let mut busy = state(RewriterState::Ready);
            busy.running = Some(running("other", "x"));
            let mut d = done("d", "words");
            d.versions = vec![version("was", Some(CLEAN_UP), 5)];
            let row = of(&busy, &d, None).unwrap();
            assert!(!enabled(&row), "one action at a time in the app");
            assert!(undo(&row).unwrap().enabled);
            assert!(!row.locked && row.shows == FieldShows::Field);
        }

        #[test]
        fn undo_follows_the_versions_down_to_the_original() {
            let ready = state(RewriterState::Ready);
            let mut d = done("d", "Summary.");
            assert_eq!(undo(&of(&ready, &d, None).unwrap()), None, "no versions");
            d.versions = vec![version("words", Some(SUMMARIZE), 5)];
            let one = undo(&of(&ready, &d, None).unwrap()).unwrap();
            assert!(one.enabled && one.action.is_some());
            d.versions.push(version("Summary.", None, 9));
            let edit = undo(&of(&ready, &d, None).unwrap()).unwrap();
            assert_eq!(edit.action, None, "an edit after the action");
            d.versions.clear();
            assert_eq!(
                undo(&of(&ready, &d, None).unwrap()),
                None,
                "undone to the original"
            );
        }

        #[test]
        fn without_the_text_model_the_row_offers_to_get_it_and_no_buttons() {
            let absent = state(RewriterState::Absent);
            let row = of(&absent, &done("d", "words"), None).unwrap();
            assert_eq!(row.left, Left::Empty);
            assert_eq!(row.line, Some(Line::GetModel));
            let mut failed = state(RewriterState::Ready);
            failed.failure = Some(ActionFailure {
                id: "d".into(),
                action: CLEAN_UP.into(),
                error: RewriteError::TooLong,
            });
            let row = of(&failed, &done("d", "words"), None).unwrap();
            assert_eq!(row.line, Some(Line::Failed(RewriteError::TooLong)));
            let other = of(&failed, &done("e", "words"), None).unwrap();
            assert_eq!(other.line, None, "the failure of another dictation");
        }

        #[test]
        fn an_editor_takes_the_text_of_an_action_as_its_original_so_no_bogus_offer_follows() {
            let ready = state(RewriterState::Ready);
            let before = done("d", "I will ring jon");
            let opened = ReviewActions::of_dictation(&ready, "d", Some(&before)).stamp();
            let mut after = done("d", "I will ring Jon");
            after.versions = vec![version("I will ring jon", Some(CLEAN_UP), 7)];
            let mut busy = ready.clone();
            busy.running = Some(running("d", "I will"));
            let acting = ReviewActions::of_dictation(&busy, "d", Some(&before));
            assert!(
                !panel_actions::refreshed(opened, &acting),
                "not while it runs"
            );
            let changed = ReviewActions::of_dictation(&ready, "d", Some(&after));
            assert!(
                panel_actions::refreshed(opened, &changed),
                "the result came"
            );
            assert!(!panel_actions::refreshed(changed.stamp(), &changed), "once");
            let unchanged = ReviewActions::of_dictation(&ready, "d", Some(&before));
            assert!(
                !panel_actions::refreshed(opened, &unchanged),
                "nothing changed"
            );
            assert!(
                panel_actions::refreshed(changed.stamp(), &unchanged),
                "an undo back to the original"
            );
            let shown = after.text.trim();
            assert_eq!(
                replacement_offer(before.text.trim(), shown, &[]),
                Some(("jon".into(), "Jon".into())),
                "a stale original would offer what the action wrote"
            );
            assert_eq!(
                save_edit(shown, shown),
                Save::Unchanged,
                "refreshed: no edit"
            );
            assert_eq!(
                replacement_offer(shown, "I will ring Jon soon", &[]),
                None,
                "only what the user typed counts"
            );
        }
    }

    #[test]
    fn a_failed_or_silent_microphone_says_blocked_while_the_switches_block_it() {
        const BLOCKED: Permission = Permission::Missing { can_request: false };
        let blocked = t!(crate::commands::MIC_BLOCKED);
        let failed = MicProblem::Failed("access denied".into());
        assert_eq!(mic_problem_text_with(&failed, BLOCKED), blocked);
        assert_eq!(mic_problem_text_with(&MicProblem::Silent, BLOCKED), blocked);
        let allowed = mic_problem_text_with(&failed, Permission::NotNeeded);
        assert_eq!(allowed, t!("dictation.section.mic_failed"));
        assert!(!allowed.contains("access denied"), "{allowed}");
        assert_ne!(
            mic_problem_text_with(&MicProblem::NoDevice, BLOCKED),
            blocked,
            "no device is said as it is"
        );
    }

    #[test]
    fn a_microphone_blocked_for_a_phrase_says_so_without_the_dictation() {
        const BLOCKED: Permission = Permission::Missing { can_request: false };
        let failed = MicProblem::Failed("access denied".into());
        let blocked = phrase_mic_refusal(MicAccess::Blocked).unwrap();
        for problem in [&failed, &MicProblem::Silent] {
            assert_eq!(phrase_mic_text(problem, BLOCKED), blocked);
        }
        for (problem, permission) in [
            (&failed, Permission::NotNeeded),
            (&MicProblem::NoDevice, BLOCKED),
            (&MicProblem::DiskFull, BLOCKED),
        ] {
            let same = mic_problem_text_with(problem, permission);
            assert_eq!(phrase_mic_text(problem, permission), same);
        }
        let asked = phrase_mic_refusal(MicAccess::Ask).unwrap();
        for text in [blocked, asked] {
            assert!(!text.contains("dictation"), "{text}");
        }
        assert_eq!(phrase_mic_refusal(MicAccess::Go), None);
    }
}
