//! The text models in the service: their files, downloads and deletes beside the speech model's,
//! and the model in memory as the snapshot shows it.

use super::*;
use crate::service::text_model::{TEXT_DIR, TEXT_MODELS, text_model};
use toolcrab_llm::fake::Reply;

const E2B: ModelKind = ModelKind::Gemma4E2b;
const E4B: ModelKind = ModelKind::Gemma4E4b;
const B12: ModelKind = ModelKind::Gemma4_12b;

impl Rig {
    fn text_dir(&self) -> PathBuf {
        self.models().join(TEXT_DIR)
    }

    fn install_text(&self, kind: ModelKind) {
        let file = text_model(kind).file;
        install_file(&self.text_dir(), file.file, file.bytes);
    }
}

fn state(handle: &DictationHandle, kind: ModelKind) -> ModelState {
    handle
        .snapshot()
        .text_model
        .models
        .into_iter()
        .find(|m| m.kind == kind)
        .unwrap()
        .state
}

fn downloading(kind: ModelKind, done: u64) -> ModelState {
    ModelState::Downloading {
        done,
        total: text_model(kind).file.bytes,
    }
}

fn ask(_handle: &DictationHandle, rig: &Rig, text: &str) -> Result<String, toolcrab_llm::Error> {
    rig.text.engine().reply(Reply::text(text));
    rig.text
        .run("sys", "user", &mut |_| {}, &AtomicBool::new(false))
}

#[test]
fn the_snapshot_lists_every_text_model_with_the_choice_and_the_advice() {
    let rig = rig("text-snapshot");
    rig.install_text(E2B);
    let handle = rig.start();
    let text = handle.snapshot().text_model;
    assert_eq!(text.chosen, E4B, "the default");
    assert_eq!(text.advised, Some(E4B), "16 GiB");
    assert_eq!(text.memory, Some(16 << 30));
    assert_eq!(text.loaded, None);
    assert_eq!(
        text.models
            .iter()
            .map(|m| (m.kind, m.state.clone()))
            .collect::<Vec<_>>(),
        [
            (E2B, ModelState::Ready),
            (E4B, ModelState::Missing),
            (B12, ModelState::Missing)
        ]
    );
    assert_eq!(text.models.len(), TEXT_MODELS.len());
    let status = crate::commands::status(&handle.snapshot(), None, None);
    assert_eq!(status["text_model"]["chosen"], "gemma-4-e4b");
    assert_eq!(status["text_model"]["advised"], "gemma-4-e4b");
    assert_eq!(status["text_model"]["models"][0]["state"], "ready");
    assert_eq!(status["text_model"]["models"][0]["in_memory"], false);
    assert_eq!(
        status["text_model"]["models"][2]["bytes"],
        text_model(B12).file.bytes
    );
    handle.shutdown();
}

#[test]
fn a_text_model_downloads_into_its_folder_beside_the_speech_download() {
    let rig = rig("text-download");
    let handle = rig.start();
    rig.fetch.hold.store(true, Ordering::SeqCst);
    handle.model_download().unwrap();
    handle.text_model_download(E2B).unwrap();
    wait_for("both downloads", || {
        state(&handle, E2B) == downloading(E2B, 0)
            && matches!(handle.snapshot().model, ModelState::Downloading { .. })
    });
    assert_eq!(
        state(&handle, E4B),
        ModelState::Missing,
        "only the asked one"
    );
    handle.text_model_download(E2B).unwrap();
    rig.fetch.hold.store(false, Ordering::SeqCst);
    wait_for("the end", || {
        state(&handle, E2B) == ModelState::Ready && handle.snapshot().model == ModelState::Ready
    });
    assert!(rig.text_dir().join(text_model(E2B).file.file).is_file());
    assert!(!rig.models().join(text_model(E2B).file.file).exists());
    let fetched = lock(&rig.fetch.fetched).clone();
    assert_eq!(
        fetched.iter().filter(|id| **id == E2B.id()).count(),
        1,
        "asking again while it runs is one download: {fetched:?}"
    );
    handle.text_model_download(E2B).unwrap();
    assert_eq!(
        lock(&rig.fetch.fetched).len(),
        fetched.len(),
        "already there"
    );
    handle.shutdown();
}

#[test]
fn a_cancel_stops_the_text_download_and_the_next_one_starts_again() {
    let rig = rig("text-cancel");
    let handle = rig.start();
    rig.fetch.hold.store(true, Ordering::SeqCst);
    handle.text_model_download(E4B).unwrap();
    wait_for("the start", || state(&handle, E4B) == downloading(E4B, 0));
    handle.text_model_cancel().unwrap();
    assert_eq!(state(&handle, E4B), ModelState::Missing, "at once");
    wait_for("the thread's end", || {
        handle.text_model_delete(E4B) == Ok(false)
    });
    handle.text_model_cancel().unwrap();
    rig.fetch.hold.store(false, Ordering::SeqCst);
    handle.text_model_download(E4B).unwrap();
    wait_for("the second", || state(&handle, E4B) == ModelState::Ready);
    assert_eq!(*lock(&rig.fetch.fetched), [E4B.id(), E4B.id()]);
    assert_eq!(
        handle.snapshot().model,
        ModelState::Missing,
        "speech untouched"
    );
    handle.shutdown();
}

#[test]
fn another_text_model_takes_over_the_download() {
    let rig = rig("text-switch");
    let handle = rig.start();
    rig.fetch.hold.store(true, Ordering::SeqCst);
    handle.text_model_download(B12).unwrap();
    wait_for("the first", || state(&handle, B12) == downloading(B12, 0));
    handle.text_model_download(E2B).unwrap();
    assert_eq!(state(&handle, B12), ModelState::Missing, "stopped");
    wait_for("the second", || state(&handle, E2B) == downloading(E2B, 0));
    rig.fetch.hold.store(false, Ordering::SeqCst);
    wait_for("its end", || state(&handle, E2B) == ModelState::Ready);
    assert_eq!(state(&handle, B12), ModelState::Missing);
    assert_eq!(*lock(&rig.fetch.fetched), [B12.id(), E2B.id()]);
    handle.shutdown();
}

#[test]
fn a_failed_text_download_marks_only_its_model_and_a_retry_clears_it() {
    let rig = rig("text-fail");
    let handle = rig.start();
    *lock(&rig.fetch.fail) = Some(DownloadError::Http(404));
    handle.text_model_download(E4B).unwrap();
    wait_for("the failure", || {
        matches!(state(&handle, E4B), ModelState::Failed(_))
    });
    let ModelState::Failed(why) = state(&handle, E4B) else {
        unreachable!()
    };
    assert_eq!(why.cause, FailureCause::Server(404));
    assert_eq!(state(&handle, E2B), ModelState::Missing);
    assert_eq!(
        handle.snapshot().model,
        ModelState::Missing,
        "not the speech model"
    );
    handle.text_model_download(E4B).unwrap();
    wait_for("the retry", || state(&handle, E4B) == ModelState::Ready);
    handle.shutdown();
}

#[test]
fn a_text_model_is_deleted_unless_it_downloads() {
    let rig = rig("text-delete");
    rig.install_text(E2B);
    let handle = rig.start();
    rig.fetch.hold.store(true, Ordering::SeqCst);
    handle.text_model_download(B12).unwrap();
    wait_for("the download", || {
        state(&handle, B12) == downloading(B12, 0)
    });
    assert_eq!(
        handle.text_model_delete(B12),
        Err(Error::Model(ModelRefusal::Downloading))
    );
    assert_eq!(handle.text_model_delete(E2B), Ok(true), "beside a download");
    assert_eq!(state(&handle, E2B), ModelState::Missing);
    assert!(!rig.text_dir().join(text_model(E2B).file.file).exists());
    assert_eq!(handle.text_model_delete(E2B), Ok(false), "gone");
    assert_eq!(handle.text_model_delete(E4B), Ok(false), "never there");
    rig.fetch.hold.store(false, Ordering::SeqCst);
    handle.shutdown();
}

#[test]
fn the_chosen_model_in_memory_is_unloaded_before_its_file_is_deleted() {
    let rig = rig("text-loaded");
    rig.install_text(E4B);
    let handle = rig.start();
    assert_eq!(ask(&handle, &rig, "fine"), Ok("fine".into()));
    wait_for("the snapshot", || {
        handle.snapshot().text_model.loaded == Some(E4B)
    });
    let status = crate::commands::status(&handle.snapshot(), None, None);
    assert_eq!(status["text_model"]["models"][1]["in_memory"], true);
    assert_eq!(
        handle.text_model_delete(E4B),
        Ok(true),
        "the chosen one too"
    );
    assert_eq!(handle.snapshot().text_model.loaded, None);
    assert_eq!(state(&handle, E4B), ModelState::Missing);
    assert!(matches!(
        ask(&handle, &rig, "x"),
        Err(toolcrab_llm::Error::ModelMissing(_))
    ));
    assert_eq!(rig.text.engine().loads(), 1);
    handle.shutdown();
}

#[test]
fn the_settings_choose_the_model_and_how_long_it_stays() {
    let rig = rig("text-settings");
    rig.install_text(E4B);
    rig.install_text(E2B);
    let handle = rig.start();
    ask(&handle, &rig, "a").unwrap();
    let mut changed = settings();
    changed.text_model = E2B.id().into();
    handle.apply_settings(changed.clone()).unwrap();
    assert_eq!(handle.snapshot().text_model.chosen, E2B);
    wait_for("the old model out", || {
        handle.snapshot().text_model.loaded.is_none()
    });
    ask(&handle, &rig, "b").unwrap();
    assert_eq!(rig.text.engine().calls()[1].kind, E2B);
    changed.text_model_keep = Keep::AtOnce.as_config().into();
    handle.apply_settings(changed).unwrap();
    wait_for("unloaded", || handle.snapshot().text_model.loaded.is_none());
    ask(&handle, &rig, "c").unwrap();
    wait_for("unloaded after the answer", || {
        handle.snapshot().text_model.loaded.is_none()
    });
    assert_eq!(rig.text.engine().loads(), 3);
    let mut unknown = settings();
    unknown.text_model = "gpt".into();
    handle.apply_settings(unknown).unwrap();
    assert_eq!(handle.snapshot().text_model.chosen, E4B, "the default");
    handle.shutdown();
}

#[test]
fn the_rewriter_is_ready_exactly_while_the_chosen_model_is_there() {
    let rig = rig("text-rewriter");
    rig.install_text(E4B);
    let mut deps = rig.deps();
    deps.rewriter = Arc::new(ModelRewriter::new(deps.text.clone()));
    let handle = DictationHandle::start(deps, settings()).unwrap();
    wait_for("the load", || handle.snapshot().loaded);
    let ready = |handle: &DictationHandle| handle.snapshot().rewriter;
    assert_eq!(
        ready(&handle),
        RewriterState::Ready,
        "the default E4B is there"
    );
    let mut small = settings();
    small.text_model = E2B.id().into();
    handle.apply_settings(small.clone()).unwrap();
    assert_eq!(ready(&handle), RewriterState::Absent, "E2B is not there");
    rig.fetch.hold.store(true, Ordering::SeqCst);
    handle.text_model_download(E2B).unwrap();
    wait_for("the start", || state(&handle, E2B) == downloading(E2B, 0));
    assert_eq!(
        ready(&handle),
        RewriterState::Absent,
        "not while it downloads"
    );
    rig.fetch.hold.store(false, Ordering::SeqCst);
    wait_for("the download", || state(&handle, E2B) == ModelState::Ready);
    assert_eq!(ready(&handle), RewriterState::Ready);
    handle.apply_settings(settings()).unwrap();
    assert_eq!(ready(&handle), RewriterState::Ready, "back to E4B");
    assert_eq!(handle.text_model_delete(E2B), Ok(true));
    assert_eq!(ready(&handle), RewriterState::Ready, "another model's file");
    assert_eq!(handle.text_model_delete(E4B), Ok(true));
    assert_eq!(ready(&handle), RewriterState::Absent, "at once");
    handle.shutdown();
}

#[test]
fn the_rewriter_follows_the_text_module_started_and_stopped_under_a_running_dictation() {
    let rig = rig("text-module-late");
    rig.install_text(E4B);
    let mut deps = rig.deps();
    let text = deps.text.clone();
    text.stop();
    deps.rewriter = Arc::new(ModelRewriter::new(text.clone()));
    let handle = DictationHandle::start(deps, settings()).unwrap();
    wait_for("the load", || handle.snapshot().loaded);
    let ready = |handle: &DictationHandle| handle.snapshot().rewriter;
    assert_eq!(ready(&handle), RewriterState::Absent, "the module is off");
    text.start().unwrap();
    wait_for("the module on", || ready(&handle) == RewriterState::Ready);
    text.stop();
    wait_for("the module off", || ready(&handle) == RewriterState::Absent);
    handle.shutdown();
}
