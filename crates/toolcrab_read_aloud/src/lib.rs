//! Read aloud: text read in a voice of the voice model on this machine. So far its voice model:
//! the set of files this machine's quality tier gets, its download and deletion, the holder that
//! keeps it in memory within the app's memory budget, its `[read_aloud]` settings and
//! `read_aloud.status`. Offered only where `toolcrab_tts::tier` gives a tier, and in a real build
//! only once `OFFERED` is on. `service` holds the logic and must not import gpui; `ui` holds the
//! Settings page.

pub mod service;
pub mod ui;

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use toolcrab_core::setting::{Kind, SettingSpec};
use toolcrab_core::{Command, CommandSpec, Effect, Feature, LogArgs};
use toolcrab_engine_kit::{Budget, Clock, Keep};
use toolcrab_fetch::UreqHttp;
use toolcrab_fetch::set::{HttpFetch, ModelState};
use toolcrab_platform::Capability;
use toolcrab_tts::models::ModelSet;
use toolcrab_tts::{Language, ProcessEngine, Tier};

use service::{Deps, Model, Publish, Reason, State, Status};

/// Whether the app registers Read aloud (its row in Modules, its page, its commands). Off until
/// it reads text; its own tests and the app's run it all the same.
pub const OFFERED: bool = false;

pub const ID: &str = "read_aloud";
pub const STATUS: &str = "read_aloud.status";
pub const MODEL_DOWNLOAD: &str = "read_aloud.model_download";
pub const MODEL_CANCEL: &str = "read_aloud.model_cancel";
pub const MODEL_DELETE: &str = "read_aloud.model_delete";
/// The folder of the voice model's files in the app's `models` folder.
const VOICE_DIR: &str = "voice";
/// The `default_language` word for the app's language when the voices speak it, else English.
pub const AUTO: &str = "auto";
/// The reading speed's range, in percent of the voice's own pace (the player's 0.5x to 2x).
const MIN_SPEED_PERCENT: i64 = 50;
const MAX_SPEED_PERCENT: i64 = 200;

/// The languages read, by the code `default_language` stores: those with voices
/// (`toolcrab_tts::voices`).
pub const LANGUAGES: [(&str, Language); 8] = [
    ("en", Language::En),
    ("de", Language::De),
    ("es", Language::Es),
    ("fr", Language::Fr),
    ("it", Language::It),
    ("pt", Language::Pt),
    ("ru", Language::Ru),
    ("uk", Language::Uk),
];

/// The `[read_aloud]` section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReadAloudSettings {
    /// A `Keep` word: how long the voice model stays in memory.
    pub keep: String,
    /// The reading speed in percent, `MIN_SPEED_PERCENT..=MAX_SPEED_PERCENT`.
    pub speed_percent: i64,
    /// `AUTO` or a code of `LANGUAGES`: the language of text whose language is unclear.
    pub default_language: String,
}

impl Default for ReadAloudSettings {
    fn default() -> Self {
        Self {
            keep: Keep::default().as_config().into(),
            speed_percent: 100,
            default_language: AUTO.into(),
        }
    }
}

impl ReadAloudSettings {
    /// How long the voice model stays in memory; the default for an unknown word.
    pub fn keep(&self) -> Keep {
        Keep::from_config(&self.keep).unwrap_or_default()
    }

    /// The speed as the player takes it, 1.0 at the voice's own pace; 1.0 for a value out of
    /// range.
    pub fn speed(&self) -> f32 {
        match self.speed_percent {
            percent @ MIN_SPEED_PERCENT..=MAX_SPEED_PERCENT => percent as f32 / 100.0,
            _ => 1.0,
        }
    }

    /// The code of the language of unclear text when the app shows `ui_locale` (`en`, `pt-BR`):
    /// the chosen one, or for `AUTO` or an unknown code the app's language when it is read,
    /// else English.
    pub fn language(&self, ui_locale: &str) -> &'static str {
        let app = ui_locale.split('-').next().unwrap_or_default();
        self.chosen_language()
            .or_else(|| read_code(app))
            .unwrap_or("en")
    }

    /// The code of `default_language` when it names a language read; `None` for `AUTO` and
    /// an unknown code.
    pub fn chosen_language(&self) -> Option<&'static str> {
        read_code(&self.default_language)
    }
}

/// `code` as a code of `LANGUAGES`, when it is one.
fn read_code(code: &str) -> Option<&'static str> {
    LANGUAGES
        .iter()
        .find(|(known, _)| *known == code)
        .map(|(code, _)| *code)
}

/// The registry entries of `[read_aloud]`.
pub fn settings() -> Vec<SettingSpec> {
    let defaults = ReadAloudSettings::default();
    let spec = |key, label, kind, default, description| {
        SettingSpec::new(ID, key, label, kind, default, description).page("Read aloud")
    };
    vec![
        spec(
            "keep",
            "Keep the voice model in memory",
            Kind::Enum(Keep::ALL.map(Keep::as_config).to_vec()),
            json!(defaults.keep),
            "How long the voice model stays in memory after it reads: at_once (unloaded after \
             each reading), five_minutes (after five minutes without one) or while_running \
             (while the app runs, unless another model needs the memory). Loading it again takes \
             about a second.",
        ),
        spec(
            "speed_percent",
            "Reading speed",
            Kind::Integer {
                min: MIN_SPEED_PERCENT,
                max: MAX_SPEED_PERCENT,
            },
            json!(defaults.speed_percent),
            "How fast the voice reads, in percent of its own pace: 50 (half as fast) to 200 \
             (twice as fast); the pitch stays.",
        ),
        spec(
            "default_language",
            "Default language",
            Kind::Enum(
                [AUTO]
                    .into_iter()
                    .chain(LANGUAGES.map(|(code, _)| code))
                    .collect(),
            ),
            json!(defaults.default_language),
            "The language text is read in when its own cannot be told: auto (the app's language \
             when the voices speak it, else en) or one of en, de, es, fr, it, pt, ru, uk.",
        ),
    ]
}

/// The quality tier of this computer: its GPU for the models and its memory; `None`: not
/// offered here.
fn this_tier() -> Option<Tier> {
    let gpu = toolcrab_platform::capabilities().offers(Some(Capability::ModelGpu));
    toolcrab_tts::tier(gpu, toolcrab_platform::machine_facts().memory)
}

/// Wall time for the holder's idle unload.
struct WallClock;

impl Clock for WallClock {
    fn now_ms(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_millis() as u64)
    }
}

/// Makes `dir` and keeps it out of backups; a failure is logged and changes nothing else.
fn keep_out_of_backups(dir: &std::path::Path) {
    let result = toolcrab_platform::owner_only::create_dirs(dir)
        .map_err(|error| toolcrab_platform::BackupExclusionError::Failed(error.to_string()))
        .and_then(|()| toolcrab_platform::exclude_from_backup(dir));
    if let Err(toolcrab_platform::BackupExclusionError::Failed(why)) = result {
        log::warn!(
            "read aloud: {} is not excluded from backups: {why}",
            dir.display()
        );
    }
}

/// Starts the real service: the set of this computer's tier in the app's `models` folder, the
/// helper beside the app.
fn start_system(
    budget: Option<Arc<Budget>>,
    keep: Keep,
    publish: Publish,
) -> Result<Arc<dyn Model>> {
    let tier = this_tier().ok_or_else(|| anyhow!("Read aloud is not offered on this computer"))?;
    let models = toolcrab_platform::app_dirs()?.data.join("models");
    let deps = Deps {
        dir: models.join(VOICE_DIR),
        set: ModelSet::of(tier.quant),
        fetch: Arc::new(HttpFetch(UreqHttp::new())),
        engine: Box::new(move || {
            keep_out_of_backups(&models);
            toolcrab_tts::helper_path().map(ProcessEngine::new)
        }),
        clock: Arc::new(WallClock),
        budget,
    };
    Ok(service::start(deps, keep, publish)?)
}

/// Starts the service with what the app shares (`ReadAloudFeature::start_model`).
type StartModel = dyn Fn(Option<Arc<Budget>>, Keep, Publish) -> Result<Arc<dyn Model>>;

type OnChange = Arc<dyn Fn() + Send + Sync>;

/// What the feature and its UI share: the settings, the running service and its last status.
#[derive(Default)]
pub struct Shared {
    settings: Mutex<ReadAloudSettings>,
    model: Mutex<Option<Arc<dyn Model>>>,
    status: Mutex<Option<Status>>,
    on_change: Mutex<Option<OnChange>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl Shared {
    /// The service's last status; `None` while it does not run.
    pub fn status(&self) -> Option<Status> {
        lock(&self.status).clone()
    }

    /// Called after each new status, from the thread that made it.
    pub fn set_on_change(&self, on_change: OnChange) {
        *lock(&self.on_change) = Some(on_change);
    }

    /// The saved settings, given at start and after every change.
    pub fn set_settings(&self, settings: ReadAloudSettings) {
        let keep = settings.keep();
        *lock(&self.settings) = settings;
        let model = lock(&self.model).clone();
        if let Some(model) = model {
            model.set_keep(keep);
        }
    }

    fn publish(&self, status: Option<Status>) {
        *lock(&self.status) = status;
        let on_change = lock(&self.on_change).clone();
        if let Some(on_change) = on_change {
            on_change();
        }
    }
}

pub struct ReadAloudFeature {
    shared: Arc<Shared>,
    /// The memory limit the voice model shares with the other models; none: no limit.
    budget: Option<Arc<Budget>>,
    start_model: Box<StartModel>,
}

impl Default for ReadAloudFeature {
    fn default() -> Self {
        Self {
            shared: Arc::default(),
            budget: None,
            start_model: Box::new(start_system),
        }
    }
}

impl ReadAloudFeature {
    /// Counts the voice model in `budget`, the memory limit the app's models share.
    pub fn with_budget(mut self, budget: Arc<Budget>) -> Self {
        self.budget = Some(budget);
        self
    }

    pub fn shared(&self) -> Arc<Shared> {
        self.shared.clone()
    }
}

/// `read_aloud.status`'s answer for `status` with `settings`, in an app shown in `ui_locale`.
/// It names no path: the helper's is on the page and in the log.
fn status_json(status: &Status, settings: &ReadAloudSettings, ui_locale: &str) -> Value {
    let (reason, detail) = match &status.state {
        State::Ready => (None, None),
        State::Unready(reason) => match reason {
            Reason::Starting => (Some("starting"), None),
            Reason::HelperMissing(_) => (
                Some("helper_missing"),
                Some("the speech helper is not beside the app; install the app again".into()),
            ),
            Reason::EngineFailed(why) => (Some("engine_failed"), Some(why.clone())),
            Reason::NoModel => (Some("no_model"), None),
            Reason::Downloading { .. } => (Some("downloading"), None),
            Reason::DownloadFailed(why) => (Some("download_failed"), Some(why.detail.clone())),
        },
    };
    let files = match &status.model {
        ModelState::Missing => "missing",
        ModelState::Downloading { .. } => "downloading",
        ModelState::Ready => "downloaded",
        ModelState::Failed(_) => "failed",
    };
    let mut answer = json!({
        "state": if reason.is_none() { "ready" } else { "unready" },
        "model": status.set.id,
        "bytes": status.set.bytes(),
        "files": files,
        "keep": settings.keep().as_config(),
        "speed_percent": settings.speed_percent,
        "default_language": settings.default_language,
        "default_language_in_use": settings.language(ui_locale),
    });
    if let Some(reason) = reason {
        answer["reason"] = json!(reason);
    }
    if let Some(detail) = detail {
        answer["detail"] = json!(detail);
    }
    match &status.model {
        ModelState::Downloading { done, total } => answer["downloaded"] = json!(done.min(total)),
        ModelState::Failed(why) => answer["download_error"] = json!(why.detail),
        ModelState::Missing | ModelState::Ready => {}
    }
    if let Some(why) = &status.delete_failure {
        answer["delete_error"] = json!(format!("a file could not be deleted: {}", why.kind));
    }
    answer
}

impl Feature for ReadAloudFeature {
    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "Read aloud"
    }

    fn description(&self) -> &'static str {
        "Reads text aloud in a voice on this computer."
    }

    fn needs(&self) -> Option<Capability> {
        Some(Capability::ModelGpu)
    }

    /// Its own tests run it on any machine, with fakes.
    fn available(&self) -> bool {
        cfg!(test) || (self.offers(self.needs()) && this_tier().is_some())
    }

    fn start(&mut self) -> Result<()> {
        let keep = lock(&self.shared.settings).keep();
        let shared = Arc::downgrade(&self.shared);
        let publish: Publish = Arc::new(move |status| {
            if let Some(shared) = shared.upgrade() {
                shared.publish(Some(status));
            }
        });
        match (self.start_model)(self.budget.clone(), keep, publish) {
            Ok(model) => {
                *lock(&self.shared.model) = Some(model);
                Ok(())
            }
            Err(error) => {
                // The service may have published its start before the error.
                self.shared.publish(None);
                Err(error)
            }
        }
    }

    fn stop(&mut self) {
        let model = lock(&self.shared.model).take();
        if let Some(model) = model {
            model.stop();
            self.shared.publish(None);
        }
    }

    fn commands(&self) -> Vec<CommandSpec> {
        vec![
            CommandSpec::without_params(
                STATUS,
                "Show whether Read aloud can read now, and why not. `state` is ready or unready \
                 with a `reason` (starting, helper_missing, engine_failed, no_model, downloading, \
                 download_failed; `detail` says more). `model` and `bytes` name the voice model \
                 this computer gets and its download size; `files` is missing, downloading, \
                 downloaded or failed, with `downloaded` the bytes so far and `download_error` \
                 why the last download failed. `delete_error` says the last deletion failed; the \
                 files it left are used as they are. Then the settings as stored: \
                 `keep`, `speed_percent`, `default_language` (auto or a code), and \
                 `default_language_in_use`, the code that auto stands for now.",
                Effect::ReadOnly,
            ),
            CommandSpec::without_params(
                MODEL_DOWNLOAD,
                "Download the voice model (about 0.7 to 1 GB, once). It resumes a stopped one; \
                 nothing when it is there, unless a file of it was deleted by hand.",
                Effect::Changes,
            )
            .reaching_out()
            .logs(LogArgs::All),
            CommandSpec::without_params(
                MODEL_CANCEL,
                "Stop the download of the voice model; the next one resumes it.",
                Effect::Changes,
            )
            .logs(LogArgs::All),
            CommandSpec::without_params(
                MODEL_DELETE,
                "Delete the downloaded voice model's files. It is taken out of memory first and \
                 can be downloaded again; refused while it downloads. It answers at once; \
                 read_aloud.status shows when the files are gone, or delete_error.",
                Effect::Destructive,
            )
            .logs(LogArgs::All),
        ]
    }

    fn handle(&mut self, command: Command) -> Result<Value> {
        let Some(model) = lock(&self.shared.model).clone() else {
            bail!("Read aloud is not running");
        };
        let answer = |model: &dyn Model| {
            let settings = lock(&self.shared.settings).clone();
            status_json(&model.status(), &settings, &toolcrab_ui::i18n::locale())
        };
        match command.name.as_str() {
            STATUS => Ok(answer(&*model)),
            MODEL_DOWNLOAD => {
                model.download().map_err(|why| anyhow!(why))?;
                Ok(answer(&*model))
            }
            MODEL_CANCEL => {
                model.cancel();
                Ok(answer(&*model))
            }
            MODEL_DELETE => {
                model.delete().map_err(|why| anyhow!(why))?;
                Ok(json!({ "id": model.status().set.id, "deleting": true }))
            }
            other => bail!("unknown command `{other}`"),
        }
    }
}

#[cfg(test)]
mod tests;
