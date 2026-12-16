//! The module "Text": the owner of the app's one text model service
//! (`toolcrab_text_service::service::TextService`), which it starts and stops, and of its
//! `[text]` settings (which model, how long it stays in memory) and of the text model's commands
//! (its status, download, cancel and deletion). Dictation's text actions run on that service
//! while this module runs.

mod settings;
pub mod ui_contract;
mod window;

use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};
use toolcrab_core::{Command, CommandSpec, Effect, Feature, LogArgs};
use toolcrab_fetch::set::ModelState;
use toolcrab_llm::ModelKind;
use toolcrab_text_service::commands::{text_kind, text_model_ids, text_model_status};
use toolcrab_text_service::service::{TextModels, TextService};

pub use settings::{TextSettings, specs as settings};

pub const ID: &str = toolcrab_text_service::MODULE_ID;
pub const STATUS: &str = "text.status";
pub const MODEL_DOWNLOAD: &str = "text.model_download";
pub const MODEL_CANCEL: &str = "text.model_cancel";
pub const MODEL_DELETE: &str = "text.model_delete";

const DOWNLOADING: &str = "That model is downloading; cancel the download first.";
const NO_ID: &str = "Name the text model to delete; the ids are";

/// `text.status`: `text_model_status`, and `delete_error` (`id`, `reason`) after a failed
/// deletion.
fn status(text: &TextModels) -> Value {
    let mut answer = text_model_status(text);
    if let Some((kind, reason)) = &text.delete_error {
        answer["delete_error"] = json!({ "id": kind.id(), "reason": reason });
    }
    answer
}

/// The model the `id` argument names; without one, the chosen model.
fn model(command: &Command, text: &TextModels) -> Result<ModelKind> {
    let id = command.args["id"].as_str().unwrap_or_default();
    Ok(text_kind(id)
        .map_err(|reason| anyhow!(reason))?
        .unwrap_or(text.chosen))
}

fn id_param(about: String) -> Value {
    json!({ "type": "string", "description": about })
}

/// The feature over the app's one text model service; running means the service is started.
pub struct TextFeature {
    service: TextService,
}

impl TextFeature {
    pub fn new(service: TextService) -> Self {
        Self { service }
    }

    /// The service it starts and stops.
    pub fn service(&self) -> &TextService {
        &self.service
    }
}

impl Feature for TextFeature {
    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "Text"
    }

    fn description(&self) -> &'static str {
        "Keeps the text model on this computer; Dictation's text actions run on it."
    }

    fn start(&mut self) -> Result<()> {
        Ok(self.service.start()?)
    }

    fn stop(&mut self) {
        self.service.stop();
    }

    fn commands(&self) -> Vec<CommandSpec> {
        vec![
            CommandSpec::without_params(
                STATUS,
                "Show the text model's files and which one is chosen. `chosen` is the setting \
                 text.model, `advised` the one this computer's memory suits (null when unknown). \
                 `models` gives each one's `id`, `state` (missing, downloading with `done_bytes` \
                 and `total_bytes`, ready, or failed with `reason`), download size `bytes` and \
                 whether it is `in_memory`. `delete_error` (`id`, `reason`) says the last \
                 deletion of a model failed.",
                Effect::ReadOnly,
            ),
            CommandSpec {
                name: MODEL_DOWNLOAD.into(),
                description: "Download the file of the text model. It resumes a stopped one; one \
                              model downloads at a time, so another one's download stops (and \
                              resumes later). It answers text.status."
                    .into(),
                params: json!({
                    "type": "object",
                    "properties": {
                        "id": id_param(format!(
                            "The model's id: {}. Without it, the chosen one (setting \
                             text.model).",
                            text_model_ids()
                        )),
                    },
                    "x-positional": ["id"],
                }),
                effect: Effect::Changes,
                rules: Default::default(),
            }
            .logs(LogArgs::All)
            .reaching_out(),
            CommandSpec::without_params(
                MODEL_CANCEL,
                "Stop the download of the text model; the next one resumes it. It answers \
                 text.status.",
                Effect::Changes,
            )
            .logs(LogArgs::All),
            CommandSpec {
                name: MODEL_DELETE.into(),
                description: "Delete the downloaded file of the text model, the chosen one too. \
                              It is taken out of memory first and can be downloaded again; \
                              refused while it downloads. It answers at once; text.status shows \
                              when the file is gone, or delete_error."
                    .into(),
                params: json!({
                    "type": "object",
                    "properties": {
                        "id": id_param(format!(
                            "The model's id, as text.status lists them: {}.",
                            text_model_ids()
                        )),
                    },
                    "required": ["id"],
                    "x-positional": ["id"],
                }),
                effect: Effect::Destructive,
                rules: Default::default(),
            }
            .logs(LogArgs::All),
        ]
    }

    fn handle(&mut self, command: Command) -> Result<Value> {
        let text = self.service.status();
        match command.name.as_str() {
            STATUS => Ok(status(&text)),
            MODEL_DOWNLOAD => {
                self.service.download(model(&command, &text)?)?;
                Ok(status(&self.service.status()))
            }
            MODEL_CANCEL => {
                self.service.cancel();
                Ok(status(&self.service.status()))
            }
            MODEL_DELETE => {
                if command.args["id"].as_str() == Some("") {
                    bail!("{NO_ID} {}.", text_model_ids());
                }
                let kind = model(&command, &text)?;
                let downloading = text.models.iter().any(|model| {
                    model.kind == kind && matches!(model.state, ModelState::Downloading { .. })
                });
                if downloading {
                    bail!(DOWNLOADING);
                }
                // The deletion waits for an answer that runs; `handle` runs on the main thread.
                let service = self.service.clone();
                std::thread::Builder::new()
                    .name("toolcrab-text-model-delete".into())
                    .spawn(move || {
                        let _ = service.delete(kind);
                    })
                    .map_err(|error| anyhow!("cannot start the deletion: {error}"))?;
                Ok(json!({ "id": kind.id(), "deleting": true }))
            }
            other => bail!("unknown command `{other}`"),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, mpsc};
    use std::time::{Duration, Instant};

    use toolcrab_core::testing::TempDir;
    use toolcrab_core::{CommandError, Registry};
    use toolcrab_fetch::testing::{FakeFetch, Step, install};
    use toolcrab_llm::fake::{FakeEngine, Reply};
    use toolcrab_text_service::catalog::{TEXT_DIR, text_model};
    use toolcrab_text_service::holder::Holder;
    use toolcrab_text_service::testing::{Gate, HandClock, NoSleep, lock, parts};

    use super::*;

    const E2B: ModelKind = ModelKind::Gemma4E2b;
    const E4B: ModelKind = ModelKind::Gemma4E4b;
    const B12: ModelKind = ModelKind::Gemma4_12b;

    struct Rig {
        dir: TempDir,
        /// How often the service made its parts.
        makes: Arc<AtomicUsize>,
        /// While set, making the parts fails.
        fail: Arc<AtomicBool>,
        fetch: Arc<FakeFetch>,
        holder: Arc<Holder<FakeEngine>>,
        feature: TextFeature,
    }

    impl Rig {
        fn file(&self, kind: ModelKind) -> PathBuf {
            self.dir
                .path()
                .join(TEXT_DIR)
                .join(text_model(kind).file.file)
        }

        /// A started registry with a feature over the rig's service.
        fn registry(&self) -> Registry {
            let mut registry = Registry::default();
            registry.register(Box::new(TextFeature::new(self.feature.service().clone())));
            assert!(registry.sync(&|_| true).is_empty());
            registry
        }

        /// Returns once `done` holds, looking again after each change of the service; fails
        /// after 5 s.
        fn until(&self, what: &str, done: impl Fn() -> bool) {
            let (tx, rx) = mpsc::channel();
            let _subscription = self.feature.service().subscribe(move || {
                let _ = tx.send(());
            });
            let deadline = Instant::now() + Duration::from_secs(5);
            while !done() {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() || rx.recv_timeout(left).is_err() {
                    panic!("timed out waiting for {what}");
                }
            }
        }
    }

    fn run(registry: &mut Registry, name: &str, args: Value) -> Result<Value, CommandError> {
        registry.dispatch(Command::new(name, args))
    }

    /// The feature over a stopped service whose chosen model's file is on disk.
    fn rig(name: &str) -> Rig {
        rig_with(name, FakeEngine::new(Arc::new(NoSleep)))
    }

    fn rig_with(name: &str, engine: FakeEngine) -> Rig {
        let dir = TempDir::new(&format!("text-feature-{name}"));
        let holder = Holder::start(engine, Arc::new(HandClock::default())).unwrap();
        let fetch = Arc::new(FakeFetch::default());
        let make = parts(dir.path().to_path_buf(), fetch.clone(), holder.clone());
        let makes = Arc::new(AtomicUsize::new(0));
        let fail = Arc::new(AtomicBool::new(false));
        let service = {
            let (makes, fail) = (makes.clone(), fail.clone());
            TextService::new(Box::new(move || {
                makes.fetch_add(1, Ordering::SeqCst);
                if fail.load(Ordering::SeqCst) {
                    return Err(std::io::Error::other("no models folder"));
                }
                make()
            }))
        };
        let file = text_model(service.status().chosen).file;
        install(&dir.path().join(TEXT_DIR), file.file, file.bytes);
        Rig {
            dir,
            makes,
            fail,
            fetch,
            holder,
            feature: TextFeature::new(service),
        }
    }

    #[test]
    fn a_start_starts_the_service_and_a_stop_stops_it() {
        let mut rig = rig("life");
        assert!(!rig.feature.service().status().ready(), "stopped at first");
        assert_eq!(rig.makes.load(Ordering::SeqCst), 0);
        rig.feature.start().unwrap();
        assert_eq!(rig.makes.load(Ordering::SeqCst), 1);
        assert!(rig.feature.service().status().ready(), "the file is there");
        rig.feature.stop();
        assert!(!rig.feature.service().status().ready());
    }

    #[test]
    fn a_failed_start_is_the_feature_s_error_and_a_later_start_succeeds() {
        let mut rig = rig("fail");
        rig.fail.store(true, Ordering::SeqCst);
        let error = rig.feature.start().unwrap_err();
        assert_eq!(error.to_string(), "no models folder");
        assert!(!rig.feature.service().status().ready(), "still stopped");
        rig.fail.store(false, Ordering::SeqCst);
        rig.feature.start().unwrap();
        assert_eq!(rig.makes.load(Ordering::SeqCst), 2);
        assert!(rig.feature.service().status().ready());
    }

    #[test]
    fn the_command_table_names_effects_and_agent_rules() {
        let table: Vec<(String, Effect, bool, bool, bool)> = rig("table")
            .feature
            .commands()
            .into_iter()
            .map(|spec| {
                assert!(spec.rules.gates.is_empty(), "{}", spec.name);
                (
                    spec.name.clone(),
                    spec.effect,
                    spec.rules.user_only,
                    spec.rules.reads_content,
                    spec.open_world(),
                )
            })
            .collect();
        let want = [
            (STATUS, Effect::ReadOnly, false, false, false),
            (MODEL_DOWNLOAD, Effect::Changes, false, false, true),
            (MODEL_CANCEL, Effect::Changes, false, false, false),
            (MODEL_DELETE, Effect::Destructive, false, false, false),
        ]
        .map(|(name, effect, user, reads, open)| (name.to_string(), effect, user, reads, open));
        assert_eq!(table, want);
        assert!(table.iter().all(|(name, ..)| name.starts_with("text.")));
    }

    #[test]
    fn the_status_download_and_cancel_answer_the_status_of_the_chosen_or_named_model() {
        let rig = rig("download");
        std::fs::remove_file(rig.file(E4B)).unwrap();
        let mut registry = rig.registry();
        let service = rig.feature.service();
        let answer = run(&mut registry, STATUS, json!({})).unwrap();
        assert_eq!(answer, text_model_status(&service.status()));
        assert_eq!(answer["chosen"], "gemma-4-e4b");
        assert_eq!(answer.get("delete_error"), None);

        let (_go, wait) = mpsc::channel();
        lock(&rig.fetch.0).push(Step::Wait(wait));
        let answer = run(&mut registry, MODEL_DOWNLOAD, json!({})).unwrap();
        assert_eq!(answer["models"][1]["id"], "gemma-4-e4b");
        assert_eq!(
            answer["models"][1]["state"], "downloading",
            "the chosen one"
        );
        assert_eq!(answer["models"][0]["state"], "missing");
        assert_eq!(answer["chosen"], "gemma-4-e4b", "the status");

        let answer = run(&mut registry, MODEL_CANCEL, json!({})).unwrap();
        assert_eq!(answer["models"][1]["state"], "missing");
        assert_eq!(answer, status(&service.status()));

        let answer = run(
            &mut registry,
            MODEL_DOWNLOAD,
            json!({ "id": "gemma-4-e2b" }),
        )
        .unwrap();
        assert_eq!(answer["models"][1]["state"], "missing");
        rig.until("the download", || {
            service.status().models[0].state == ModelState::Ready
        });
        assert_eq!(
            run(&mut registry, STATUS, json!({})).unwrap()["models"][0]["state"],
            "ready"
        );
        registry.sync(&|_| false);
    }

    #[test]
    fn an_unknown_model_and_a_downloading_one_are_refused_at_once() {
        let rig = rig("refused");
        let mut registry = rig.registry();
        for name in [MODEL_DOWNLOAD, MODEL_DELETE] {
            let unknown = run(&mut registry, name, json!({ "id": "gpt" })).unwrap_err();
            assert_eq!(
                unknown.message,
                "No text model `gpt`; the ids are gemma-4-e2b, gemma-4-e4b, gemma-4-12b.",
                "{name}"
            );
        }
        let (_go, wait) = mpsc::channel();
        lock(&rig.fetch.0).push(Step::Wait(wait));
        run(
            &mut registry,
            MODEL_DOWNLOAD,
            json!({ "id": "gemma-4-12b" }),
        )
        .unwrap();
        let downloading = run(&mut registry, MODEL_DELETE, json!({ "id": "gemma-4-12b" }));
        assert_eq!(
            downloading.unwrap_err().message,
            "That model is downloading; cancel the download first."
        );
        assert_eq!(
            run(&mut registry, STATUS, json!({})).unwrap()["models"][2]["state"],
            "downloading"
        );
        assert!(!rig.file(B12).exists());
        registry.sync(&|_| false);
    }

    #[test]
    fn a_delete_with_an_empty_id_is_refused_and_deletes_nothing() {
        let rig = rig("delete-empty");
        let mut registry = rig.registry();
        let refused = run(&mut registry, MODEL_DELETE, json!({ "id": "" })).unwrap_err();
        assert_eq!(
            refused.message,
            "Name the text model to delete; the ids are gemma-4-e2b, gemma-4-e4b, gemma-4-12b."
        );
        let service = rig.feature.service();
        assert_eq!(service.status().models[1].state, ModelState::Ready);
        assert!(rig.file(E4B).is_file(), "the chosen model stays");
        registry.sync(&|_| false);
    }

    #[test]
    fn a_delete_answers_while_an_answer_runs_and_the_status_shows_the_file_gone() {
        let (gate, starts, pass) = Gate::new();
        let rig = rig_with(
            "delete",
            FakeEngine::new(Arc::new(gate)).with_load_delay(Duration::from_millis(1)),
        );
        let mut registry = rig.registry();
        let service = rig.feature.service().clone();
        rig.holder.engine().reply(Reply::text("a"));
        let running = std::thread::spawn({
            let service = service.clone();
            move || service.run("s", "u", &mut |_| {}, &AtomicBool::new(false))
        });
        starts.recv().unwrap();
        assert_eq!(
            run(&mut registry, MODEL_DELETE, json!({ "id": "gemma-4-e4b" })).unwrap(),
            json!({ "id": "gemma-4-e4b", "deleting": true })
        );
        assert!(rig.file(E4B).is_file(), "the deletion waits for the answer");
        pass.send(()).unwrap();
        assert_eq!(running.join().unwrap(), Ok("a".into()));
        rig.until("the deletion", || {
            service.status().models[1].state == ModelState::Missing
        });
        assert!(!rig.file(E4B).exists());
        let answer = run(&mut registry, STATUS, json!({})).unwrap();
        assert_eq!(answer["models"][1]["state"], "missing", "the file is gone");
        assert_eq!(answer.get("delete_error"), None);
        registry.sync(&|_| false);
    }

    #[test]
    fn a_failed_deletion_shows_in_the_status() {
        let rig = rig("delete-failed");
        // A folder where the file goes: its removal fails.
        std::fs::create_dir_all(rig.file(E2B)).unwrap();
        let mut registry = rig.registry();
        assert_eq!(
            run(&mut registry, MODEL_DELETE, json!({ "id": "gemma-4-e2b" })).unwrap(),
            json!({ "id": "gemma-4-e2b", "deleting": true })
        );
        let service = rig.feature.service();
        rig.until("the failure", || service.status().delete_error.is_some());
        let (_, reason) = service.status().delete_error.unwrap();
        assert_eq!(
            run(&mut registry, STATUS, json!({})).unwrap()["delete_error"],
            json!({ "id": "gemma-4-e2b", "reason": reason })
        );
        registry.sync(&|_| false);
    }
}
