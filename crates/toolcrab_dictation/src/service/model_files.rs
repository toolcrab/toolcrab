//! The downloaded model files on the disk, their downloads, and the removal of one that is not
//! in use. The speech models and the text models share all of it.

use std::fmt;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;

use toolcrab_speech::download::DownloadError;
use toolcrab_speech::models::{MODELS, Model};

use super::{DownloadFailure, Error, FailureCause, Fetch, ModelState, Msg};

/// Why a model file was not deleted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelRefusal {
    /// No model of the catalog has this id; the speech detector is none of them.
    Unknown(String),
    /// The chosen model; another has to be chosen first.
    Chosen,
    /// Its download runs, or is stopping.
    Downloading,
}

impl fmt::Display for ModelRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown(id) => write!(f, "no speech model {id}"),
            Self::Chosen => f.write_str("the chosen speech model is in use"),
            Self::Downloading => f.write_str("the speech model is downloading"),
        }
    }
}

/// The ids of the catalog models (not the speech detector) among `installed`, in catalog
/// order.
pub fn downloaded(installed: &[&'static Model]) -> Vec<&'static str> {
    MODELS
        .iter()
        .filter(|model| installed.iter().any(|i| i.id == model.id))
        .map(|model| model.id)
        .collect()
}

/// Removes the file of model `id` from `dir`, unless it is `chosen` or `downloading`; `false`
/// when it was not there.
pub fn delete(
    dir: &Path,
    id: &str,
    chosen: &str,
    downloading: Option<&str>,
) -> Result<bool, Error> {
    let model = MODELS
        .iter()
        .find(|model| model.id == id)
        .ok_or_else(|| Error::Model(ModelRefusal::Unknown(id.into())))?;
    if model.id == chosen {
        return Err(Error::Model(ModelRefusal::Chosen));
    }
    remove(dir, model, downloading)
}

/// Whether the file of `model` is in `dir` with exactly its size.
pub fn present(dir: &Path, model: &Model) -> bool {
    std::fs::metadata(dir.join(model.file)).is_ok_and(|f| f.is_file() && f.len() == model.bytes)
}

/// Removes the file of `model` from `dir`, unless it is `downloading`; `false` when it was not
/// there.
pub fn remove(dir: &Path, model: &Model, downloading: Option<&str>) -> Result<bool, Error> {
    if downloading == Some(model.id) {
        return Err(Error::Model(ModelRefusal::Downloading));
    }
    let path = dir.join(model.file);
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(Error::Failed(format!("{}: {error}", path.display()))),
    }
}

/// Which download a progress or an end is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Slot {
    Speech,
    Text,
}

struct Download {
    id: &'static str,
    cancel: Arc<AtomicBool>,
    /// The model to download once the thread reports, after a cancel it may already have taken.
    again: Option<&'static str>,
    done: u64,
    total: u64,
}

/// The download of one model's files at a time, on its own thread, and the failure of the last
/// one.
#[derive(Default)]
pub(super) struct Downloads {
    current: Option<Download>,
    failure: Option<(&'static str, DownloadFailure)>,
}

impl Downloads {
    /// The model whose download runs, also while it stops.
    pub fn running(&self) -> Option<&'static str> {
        self.current.as_ref().map(|d| d.id)
    }

    /// Downloads `files` of model `id` into `dir`, reporting to `tx` as `slot`. While another
    /// model downloads, that one stops and `id` follows; while `id` itself stops, it goes on.
    pub fn start(
        &mut self,
        id: &'static str,
        files: Vec<Model>,
        dir: PathBuf,
        fetch: Arc<dyn Fetch>,
        tx: Sender<Msg>,
        slot: Slot,
    ) {
        if let Some(download) = &mut self.current {
            // The running thread may or may not have taken the cancel: if it did, `again`
            // starts the next download when it reports.
            if download.id != id {
                download.cancel.store(true, Ordering::Relaxed);
                download.again = Some(id);
            } else if download.cancel.swap(false, Ordering::Relaxed) {
                download.again = Some(id);
            }
            return;
        }
        let total: u64 = files.iter().map(|m| m.bytes).sum();
        let cancel = Arc::new(AtomicBool::new(false));
        let thread_cancel = cancel.clone();
        let spawned = std::thread::Builder::new()
            .name("toolcrab-dictation-download".into())
            .spawn(move || {
                let mut before = 0;
                for model in &files {
                    let progress = |done: u64, _: u64| {
                        let _ = tx.send(Msg::Progress {
                            slot,
                            done: before + done,
                            total,
                        });
                    };
                    if let Err(error) = fetch.fetch(model, &dir, &thread_cancel, &progress) {
                        let _ = tx.send(Msg::Downloaded(slot, Err(error)));
                        return;
                    }
                    before += model.bytes;
                }
                let _ = tx.send(Msg::Downloaded(slot, Ok(())));
            });
        self.failure = match spawned {
            Err(error) => {
                log::error!("model {id}: cannot start the download: {error}");
                Some((
                    id,
                    DownloadFailure {
                        cause: FailureCause::Unexpected,
                        detail: format!("cannot start the download: {error}"),
                    },
                ))
            }
            Ok(_) => {
                log::info!("model {id}: download started, {total} bytes");
                self.current = Some(Download {
                    id,
                    cancel,
                    again: None,
                    done: 0,
                    total,
                });
                None
            }
        };
    }

    /// Stops the download; the part kept on disk lets the next one resume.
    pub fn cancel(&mut self) {
        if let Some(download) = &mut self.current {
            download.cancel.store(true, Ordering::Relaxed);
            download.again = None;
        }
    }

    /// Forgets the last failure.
    pub fn clear_failure(&mut self) {
        self.failure = None;
    }

    pub fn progress(&mut self, done: u64, total: u64) {
        if let Some(download) = &mut self.current
            && !download.cancel.load(Ordering::Relaxed)
        {
            download.done = done;
            download.total = total;
        }
    }

    /// The end of the download's thread; the model to download next, if any.
    pub fn finished(&mut self, result: Result<(), DownloadError>) -> Option<&'static str> {
        let ended = self.current.take()?;
        match &result {
            Ok(()) => log::info!("model {}: downloaded, {} bytes", ended.id, ended.total),
            Err(DownloadError::Cancelled) => log::info!("model {}: download stopped", ended.id),
            Err(error) => log::warn!("model {}: download failed: {error}", ended.id),
        }
        self.failure = result
            .err()
            .as_ref()
            .and_then(DownloadFailure::of)
            .map(|why| (ended.id, why));
        ended.again
    }

    /// The state of model `id`, `ready` when its files are there.
    pub fn state(&self, id: &str, ready: bool) -> ModelState {
        match &self.current {
            _ if ready => ModelState::Ready,
            Some(d) if d.id == id && !d.cancel.load(Ordering::Relaxed) => ModelState::Downloading {
                done: d.done,
                total: d.total,
            },
            _ => match &self.failure {
                Some((failed, why)) if *failed == id => ModelState::Failed(why.clone()),
                _ => ModelState::Missing,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::DictationHandle;
    use crate::service::tests::{install as put, rig, settings, wait_for};
    use toolcrab_speech::models::{SMALL_Q5, TURBO_Q5, VAD, installed};

    fn model(id: &str) -> &'static Model {
        MODELS.iter().find(|m| m.id == id).unwrap()
    }

    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "toolcrab-model-files-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn downloaded_keeps_catalog_order_and_leaves_out_the_detector() {
        assert_eq!(downloaded(&[]), Vec::<&str>::new());
        assert_eq!(downloaded(&[&VAD]), Vec::<&str>::new());
        assert_eq!(
            downloaded(&[model(SMALL_Q5), &VAD, model(TURBO_Q5)]),
            [TURBO_Q5, SMALL_Q5]
        );
    }

    #[test]
    fn only_an_unused_catalog_model_is_deleted() {
        let dir = temp("refusals");
        for m in MODELS.iter().chain([&VAD]) {
            put(&dir, m);
        }
        let refused = |id: &str, downloading| delete(&dir, id, SMALL_Q5, downloading).unwrap_err();
        assert_eq!(
            refused("nope", None),
            Error::Model(ModelRefusal::Unknown("nope".into()))
        );
        assert_eq!(
            refused("", None),
            Error::Model(ModelRefusal::Unknown(String::new()))
        );
        assert_eq!(
            refused(VAD.id, None),
            Error::Model(ModelRefusal::Unknown(VAD.id.into())),
            "the detector is no model to delete"
        );
        assert_eq!(
            refused(&TURBO_Q5.to_uppercase(), None),
            Error::Model(ModelRefusal::Unknown(TURBO_Q5.to_uppercase())),
            "ids match exactly"
        );
        assert_eq!(refused(SMALL_Q5, None), Error::Model(ModelRefusal::Chosen));
        assert_eq!(
            refused(SMALL_Q5, Some(SMALL_Q5)),
            Error::Model(ModelRefusal::Chosen),
            "the chosen one first"
        );
        assert_eq!(
            refused(TURBO_Q5, Some(TURBO_Q5)),
            Error::Model(ModelRefusal::Downloading)
        );
        assert_eq!(installed(&dir).len(), MODELS.len() + 1, "nothing removed");
        assert_eq!(delete(&dir, TURBO_Q5, SMALL_Q5, Some(SMALL_Q5)), Ok(true));
        assert_eq!(delete(&dir, TURBO_Q5, SMALL_Q5, None), Ok(false), "gone");
        assert_eq!(
            installed(&dir),
            [model("turbo"), model(SMALL_Q5), &VAD],
            "only its file"
        );
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(
            delete(&dir, "turbo", SMALL_Q5, None),
            Ok(false),
            "no folder"
        );
    }

    #[test]
    fn the_service_lists_and_deletes_the_other_models() {
        let rig = rig("model-delete");
        let dir = temp("service");
        for m in [model(SMALL_Q5), model(TURBO_Q5), &VAD] {
            put(&dir, m);
        }
        let mut deps = rig.deps();
        deps.models = dir.clone();
        let handle = DictationHandle::start(deps, settings()).unwrap();
        wait_for("the load", || handle.snapshot().loaded);
        assert_eq!(settings().model().id, SMALL_Q5);
        assert_eq!(handle.snapshot().downloaded, [TURBO_Q5, SMALL_Q5]);
        assert_eq!(
            handle.model_delete(SMALL_Q5),
            Err(Error::Model(ModelRefusal::Chosen))
        );
        assert_eq!(
            handle.model_delete(VAD.id),
            Err(Error::Model(ModelRefusal::Unknown(VAD.id.into())))
        );
        assert_eq!(handle.model_delete(TURBO_Q5), Ok(true));
        assert_eq!(handle.snapshot().downloaded, [SMALL_Q5]);
        assert!(!dir.join(model(TURBO_Q5).file).exists());
        assert_eq!(handle.model_delete(TURBO_Q5), Ok(false));
        assert_eq!(
            handle.snapshot().model,
            crate::service::ModelState::Ready,
            "the chosen model stays"
        );
        drop(handle);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
