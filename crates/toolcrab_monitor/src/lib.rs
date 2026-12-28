//! System monitor: GPU, CPU, memory, swap and the models local runners (Ollama, LM Studio)
//! have loaded. Read only. [`service`] holds the logic and must not import gpui; [`ui`] holds the
//! section and the quick-strip indicators.

pub mod service;
pub mod ui;

use std::sync::Arc;

use anyhow::{Result, bail};
use serde_json::{Value, json};
use toolcrab_core::setting::{Kind, SettingSpec};
use toolcrab_core::{Command, CommandSpec, Effect, Feature, Prepare};

use service::{Sampler, Shared, SystemSource};

pub const ID: &str = "monitor";
pub const STATUS: &str = "monitor.status";

/// The `[monitor]` section of the config.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(default)]
pub struct MonitorSettings {
    /// Ask Ollama and LM Studio on this computer which models they have loaded.
    pub models: bool,
    /// The card order by id (`cpu`, `memory`, `gpu`); `None`: the default order.
    pub cards: Option<Vec<String>>,
    /// The cards shown full width in two columns; `None`: the GPU card.
    pub wide: Option<Vec<String>>,
}

impl Default for MonitorSettings {
    fn default() -> Self {
        Self {
            models: true,
            cards: None,
            wide: None,
        }
    }
}

/// The description of `[monitor] models`, as [`toolcrab_ui::i18n::english`] takes it: for macOS,
/// for the others.
const MODELS_DESCRIPTION: [&str; 2] = [
    "Ask the model runners on this Mac (127.0.0.1) which models are loaded.",
    "Ask the model runners on this %{computer} (127.0.0.1) which models are loaded.",
];

/// The `[monitor]` settings for the settings registry.
pub fn settings() -> Vec<SettingSpec> {
    use service::layout::{CardId, card_order, wide_cards};
    let names =
        |cards: Vec<CardId>| -> Vec<&'static str> { cards.into_iter().map(CardId::name).collect() };
    let [macos, others] = MODELS_DESCRIPTION;
    let cards = || Kind::List {
        members: Some(names(CardId::ALL.to_vec())),
    };
    vec![
        SettingSpec::new(
            ID,
            "models",
            "Show loaded local models (Ollama, LM Studio)",
            Kind::Bool,
            json!(MonitorSettings::default().models),
            toolcrab_ui::i18n::english(macos, others),
        )
        .page("Monitor"),
        SettingSpec::new(
            ID,
            "cards",
            "Card order",
            cards(),
            json!(names(card_order(None))),
            "The monitor cards in order; missing ones follow.",
        )
        .elsewhere("drag a card in the system monitor"),
        SettingSpec::new(
            ID,
            "wide",
            "Full-width cards",
            cards(),
            json!(names(wide_cards(None))),
            "The cards shown full width in two columns.",
        )
        .elsewhere("the width button on a card in the system monitor"),
    ]
}

pub struct MonitorFeature {
    shared: Arc<Shared>,
    sampler: Option<Sampler>,
}

impl Default for MonitorFeature {
    fn default() -> Self {
        Self {
            shared: Arc::new(Shared::new(Box::new(SystemSource))),
            sampler: None,
        }
    }
}

impl MonitorFeature {
    pub fn monitor_handle(&self) -> MonitorHandle {
        MonitorHandle {
            shared: self.shared.clone(),
        }
    }

    #[cfg(test)]
    fn with_shared(shared: Arc<Shared>) -> Self {
        Self {
            shared,
            sampler: None,
        }
    }
}

/// Cheap-to-clone access for the UI.
#[derive(Clone)]
pub struct MonitorHandle {
    shared: Arc<Shared>,
}

impl MonitorHandle {
    pub fn shared(&self) -> &Shared {
        &self.shared
    }

    pub fn apply(&self, settings: &MonitorSettings) {
        self.shared.set_models(settings.models);
        self.shared.set_layout(
            service::layout::offered(
                service::layout::card_order(settings.cards.as_deref()),
                &session(),
            ),
            service::layout::wide_cards(settings.wide.as_deref()),
        );
    }

    pub fn on_change(&self, callback: impl Fn() + Send + Sync + 'static) {
        self.shared.set_on_change(Arc::new(callback));
    }
}

/// This session's capabilities; every one in its own tests, which run on any OS with fakes.
fn session() -> toolcrab_platform::Capabilities {
    if cfg!(test) {
        toolcrab_platform::Capabilities::ALL
    } else {
        toolcrab_platform::capabilities()
    }
}

/// The status answer: the snapshot, plus `memory_percent` (one decimal) and `text`, the table the
/// CLI prints; without `gpu_percent` where `capabilities` lacks the GPU load.
fn status_value(
    snapshot: &service::snapshot::Snapshot,
    capabilities: &toolcrab_platform::Capabilities,
) -> Value {
    let mut value = serde_json::to_value(snapshot).expect("the snapshot is plain data");
    value["memory_percent"] = Value::from((snapshot.memory_percent() * 10.0).round() / 10.0);
    let gpu = capabilities.offers(service::layout::CardId::Gpu.needs());
    if !gpu && let Some(fields) = value.as_object_mut() {
        fields.remove("gpu_percent");
    }
    value["text"] = Value::String(ui::logic::table(snapshot, gpu));
    value
}

impl Feature for MonitorFeature {
    fn id(&self) -> &'static str {
        ID
    }

    fn needs(&self) -> Option<toolcrab_platform::Capability> {
        Some(toolcrab_platform::Capability::SystemSample)
    }

    /// Its own tests run it on any OS, with fakes.
    fn available(&self) -> bool {
        cfg!(test) || toolcrab_platform::capabilities().offers(self.needs())
    }

    fn name(&self) -> &'static str {
        "System monitor"
    }

    fn description(&self) -> &'static str {
        "GPU, CPU, memory and swap load, and the models Ollama or LM Studio have loaded."
    }

    fn start(&mut self) -> Result<()> {
        self.sampler = Some(Sampler::start(self.shared.clone())?);
        Ok(())
    }

    fn stop(&mut self) {
        self.sampler = None;
    }

    fn commands(&self) -> Vec<CommandSpec> {
        vec![CommandSpec::without_params(
            STATUS,
            "Show CPU, GPU, memory and swap load now. Also lists the loaded local models (Ollama, \
             LM Studio).",
            Effect::ReadOnly,
        )]
    }

    fn prepare(&self, command: &Command) -> Option<Prepare> {
        if command.name != STATUS || self.sampler.is_none() || self.shared.is_ready() {
            return None;
        }
        let shared = self.shared.clone();
        Some(Box::new(move || shared.warm()))
    }

    fn handle(&mut self, command: Command) -> Result<Value> {
        if self.sampler.is_none() {
            bail!("the system monitor is not running");
        }
        match command.name.as_str() {
            STATUS => {
                let ready = self.shared.ready();
                self.shared.keep_sampling();
                let snapshot = match ready {
                    Some(snapshot) => snapshot,
                    None => self.shared.sample_now()?,
                };
                Ok(status_value(&snapshot, &session()))
            }
            other => bail!("unknown command `{other}`"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;
    use std::time::Duration;
    use toolcrab_core::Registry;

    #[test]
    fn status_takes_a_fresh_sample_without_a_lease_and_has_a_table() {
        let (shared, source) = service::tests::shared();
        let mut registry = Registry::default();
        registry.register(Box::new(MonitorFeature::with_shared(shared.clone())));
        assert!(registry.sync(&|_| true).is_empty());
        let status = registry
            .dispatch(Command::new(STATUS, serde_json::json!({})))
            .unwrap();
        assert!(source.reads.load(Ordering::SeqCst) >= 2, "a fresh sample");
        assert_eq!(status["gpu_percent"], 37.0);
        assert_eq!(status["pressure"], "warning");
        assert_eq!(status["memory_percent"], 75.0);
        assert_eq!(status["models"][0]["runner"], "ollama");
        let text = status["text"].as_str().unwrap();
        assert!(
            text.contains("GPU") && text.contains("example-chat:7b"),
            "{text}"
        );
        assert!(shared.is_sampling(), "the command renews the lease");
    }

    /// A started monitor in a registry, as the app runs it, with its fake source.
    fn running() -> (Registry, Arc<Shared>, Arc<service::tests::FakeSource>) {
        let (shared, source) = service::tests::shared();
        let mut registry = Registry::default();
        registry.register(Box::new(MonitorFeature::with_shared(shared.clone())));
        assert!(registry.sync(&|_| true).is_empty());
        (registry, shared, source)
    }

    fn status() -> Command {
        Command::new(STATUS, serde_json::json!({}))
    }

    #[test]
    fn a_status_prepared_on_a_worker_is_answered_without_sampling_on_the_main_thread() {
        let (mut registry, shared, source) = running();
        let prepare = registry.prepare(&status()).expect("cold: a warm-up");
        let worker = std::thread::spawn(prepare);
        let worker_id = worker.thread().id();
        worker.join().unwrap();
        assert_eq!(
            source.reads_on(worker_id),
            2,
            "two CPU readings on the worker"
        );
        assert!(!shared.is_sampling(), "the warm-up starts no sampler");

        let main = std::thread::current().id();
        let status = registry.dispatch(status()).unwrap();
        assert_eq!(source.reads_on(main), 0, "no reading on the main thread");
        assert_eq!(status["gpu_percent"], 37.0);
        assert_eq!(status["cpu_percent"], 50.0, "the prepared CPU share");
        assert_eq!(status["models"][0]["runner"], "ollama");
        assert!(status["text"].as_str().unwrap().contains("GPU"));
    }

    #[test]
    fn only_a_cold_status_asks_for_a_warmup() {
        let (registry, shared, _) = running();
        assert!(registry.prepare(&status()).is_some(), "no snapshot yet");
        shared.sample_now().unwrap();
        assert!(registry.prepare(&status()).is_none(), "fresh");
        service::tests::age(
            &shared,
            toolcrab_core::lease::FRESH + Duration::from_millis(1),
        );
        assert!(registry.prepare(&status()).is_some(), "stale");
        shared.keep_sampling();
        assert!(registry.prepare(&status()).is_none(), "the sampler runs");

        let (shared, _) = service::tests::shared();
        let stopped = MonitorFeature::with_shared(shared);
        assert!(stopped.prepare(&status()).is_none(), "not running");
    }

    #[test]
    fn a_stale_snapshot_is_sampled_again() {
        let (mut registry, shared, source) = running();
        shared.sample_now().unwrap();
        service::tests::age(&shared, toolcrab_core::lease::FRESH * 10);
        registry.dispatch(status()).unwrap();
        assert_eq!(
            source.reads_on(std::thread::current().id()),
            4,
            "an unprepared cold call still answers now"
        );
    }

    #[test]
    fn without_gpu_load_the_status_has_no_gpu_field_and_no_gpu_row() {
        use toolcrab_platform::{Capabilities, Capability, Support};
        let snapshot = service::snapshot::Snapshot {
            cpu_percent: 12.0,
            memory_used: 1 << 30,
            memory_total: 4 << 30,
            ..Default::default()
        };
        let linux = Capabilities::NONE.with(Capability::SystemSample, Support::Available);
        let status = status_value(&snapshot, &linux);
        assert!(status.get("gpu_percent").is_none(), "{status}");
        assert_eq!(status["cpu_percent"], 12.0);
        assert_eq!(status["memory_percent"], 25.0);
        let text = status["text"].as_str().unwrap();
        assert!(!text.contains("GPU") && text.starts_with("CPU"), "{text}");
        let full = status_value(&snapshot, &Capabilities::ALL);
        assert_eq!(
            full["gpu_percent"],
            Value::Null,
            "no reading yet, but the GPU is there"
        );
        assert!(full["text"].as_str().unwrap().starts_with("GPU"));
    }

    #[test]
    fn a_stopped_monitor_answers_nothing() {
        let (shared, _) = service::tests::shared();
        let mut feature = MonitorFeature::with_shared(shared);
        assert!(
            feature
                .handle(Command::new(STATUS, serde_json::json!({})))
                .is_err()
        );
    }

    #[test]
    fn the_card_settings_reach_the_layout() {
        use service::layout::CardId;
        let (shared, _) = service::tests::shared();
        let handle = MonitorFeature::with_shared(shared.clone()).monitor_handle();
        handle.apply(&MonitorSettings::default());
        assert_eq!(shared.layout(), (CardId::ALL.to_vec(), vec![CardId::Gpu]));
        handle.apply(&MonitorSettings {
            cards: Some(vec!["gpu".into(), "nope".into()]),
            wide: Some(Vec::new()),
            ..MonitorSettings::default()
        });
        assert_eq!(
            shared.layout(),
            (vec![CardId::Gpu, CardId::Cpu, CardId::Memory], Vec::new())
        );
    }

    #[test]
    fn the_models_description_names_the_computer_of_each_os() {
        use toolcrab_platform::os_words::{LINUX, MACOS, WINDOWS};
        use toolcrab_ui::i18n::{english_for, words};
        let [macos, others] = MODELS_DESCRIPTION;
        for (os, computer) in [(MACOS, "Mac"), (LINUX, "computer"), (WINDOWS, "PC")] {
            assert_eq!(
                english_for(&os, macos, others),
                format!(
                    "Ask the model runners on this {computer} (127.0.0.1) which models are loaded."
                ),
                "{}",
                os.name
            );
        }
        let specs = settings();
        let models = specs.iter().find(|spec| spec.key == "models").unwrap();
        assert_eq!(models.description, english_for(&words(), macos, others));
    }

    #[test]
    fn the_models_switch_defaults_on() {
        let mut settings = toolcrab_core::Settings::default();
        assert!(settings.section::<MonitorSettings>(ID).unwrap().models);
        settings.set_key(ID, "models", false);
        assert!(!settings.section::<MonitorSettings>(ID).unwrap().models);
    }
}
