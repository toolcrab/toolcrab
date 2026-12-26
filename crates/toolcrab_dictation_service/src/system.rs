//! The dictation's real parts: the system's microphone, output, clipboard and folders.

use std::sync::{Arc, Mutex};

use anyhow::Result;
use toolcrab_core::duck::Ducking;
use toolcrab_core::notice::Notifier;
use toolcrab_fetch::UreqHttp;
use toolcrab_platform::Capability;
use toolcrab_speech::arbiter::Arbiter;

use crate::{
    CpalMicrophone, CpalSpeaker, Deps, HEARD_SOUND, HttpFetch, ID, KeepAwake, ModelRewriter,
    SystemClock, SystemOutlet, TextService, WhisperEngines, lock, random_part, system_call_mode,
};

/// The keep-awake of a recording: its own inhibition, apart from the user's keep-awake switch;
/// nothing where this session cannot keep the machine awake.
#[derive(Default)]
struct SystemAwake(Mutex<Option<Box<dyn toolcrab_platform::AwakeGuard>>>);

impl KeepAwake for SystemAwake {
    fn hold(&self, on: bool) {
        let mut guard = lock(&self.0);
        if let Some(mut held) = guard.take() {
            held.end();
        }
        if on && toolcrab_platform::capabilities().offers(Some(Capability::KeepAwake)) {
            match toolcrab_platform::keep_awake() {
                Ok(held) => *guard = Some(held),
                Err(error) => log::warn!("a dictation cannot keep awake: {error:#}"),
            }
        }
    }
}

/// The real parts, the folders under the app's data folder, over `text`, the app's text model
/// service.
pub fn system_deps(
    notifier: Notifier,
    ducking: Ducking,
    arbiter: Arbiter,
    text: TextService,
) -> Result<Deps> {
    let data = toolcrab_platform::app_dirs()?.data;
    let models = data.join("models");
    toolcrab_platform::keep_out_of_backups(&models);
    Ok(Deps {
        rewriter: Arc::new(ModelRewriter::new(text.clone())),
        text,
        root: data.join(ID),
        models,
        microphone: Box::new(CpalMicrophone),
        speaker: Box::new(CpalSpeaker),
        engines: Box::new(WhisperEngines),
        fetch: Arc::new(HttpFetch(UreqHttp::new())),
        outlet: Box::new(SystemOutlet::new()?),
        clock: Arc::new(SystemClock),
        random: Box::new(random_part),
        glances: Box::new(notifier),
        keep_awake: Box::new(SystemAwake::default()),
        ducking,
        call_mode: system_call_mode(),
        sounder: Box::new(toolcrab_platform::SystemSounder(HEARD_SOUND)),
        memory: toolcrab_platform::machine_facts().memory,
        arbiter,
    })
}
