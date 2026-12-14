//! The downloaded model files on the disk and the removal of one that is not in use; their
//! downloads run in `toolcrab_fetch::set::Downloads`. The speech models and the text models
//! share all of it.

use std::fmt;
use std::path::Path;
use std::sync::mpsc::Sender;

use toolcrab_speech::download::set::{self, Report};
use toolcrab_speech::download::{File, file_of};
use toolcrab_speech::models::{MODELS, Model};

use super::{Error, Msg};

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

/// Removes the file of model `id` and its `.part` from `dir`, unless it is `chosen` or
/// `downloading`; `false` when the file was not there.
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
    remove(dir, model.id, file_of(model), downloading)
}

/// Removes `file` of model `id` and its `.part` from `dir`, unless `id` is `downloading`; `false`
/// when the file was not there.
pub fn remove(
    dir: &Path,
    id: &str,
    file: File<'static>,
    downloading: Option<&str>,
) -> Result<bool, Error> {
    if downloading == Some(id) {
        return Err(Error::Model(ModelRefusal::Downloading));
    }
    set::remove(dir, &[file]).map_err(|error| Error::Failed(error.to_string()))
}

/// Which download a progress or an end is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Slot {
    Speech,
    Text,
}

/// Sends a download's reports to the controller as `slot`.
pub(super) fn reporter(tx: Sender<Msg>, slot: Slot) -> impl Fn(Report) + Send + 'static {
    move |report| {
        let _ = tx.send(match report {
            Report::Progress { done, total } => Msg::Progress { slot, done, total },
            Report::Finished(result) => Msg::Downloaded(slot, result),
        });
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

    #[test]
    fn a_delete_that_fails_on_the_part_still_lists_the_model_as_gone() {
        let rig = rig("model-delete-part");
        let dir = temp("service-part");
        for m in [model(SMALL_Q5), model(TURBO_Q5), &VAD] {
            put(&dir, m);
        }
        let part = dir.join(format!("{}.part", model(TURBO_Q5).file));
        std::fs::create_dir_all(part.join("inside")).unwrap();
        let mut deps = rig.deps();
        deps.models = dir.clone();
        let handle = DictationHandle::start(deps, settings()).unwrap();
        wait_for("the load", || handle.snapshot().loaded);
        assert_eq!(handle.snapshot().downloaded, [TURBO_Q5, SMALL_Q5]);
        assert!(matches!(
            handle.model_delete(TURBO_Q5),
            Err(Error::Failed(reason)) if reason.contains(".part")
        ));
        assert!(!dir.join(model(TURBO_Q5).file).exists());
        assert_eq!(handle.snapshot().downloaded, [SMALL_Q5]);
        drop(handle);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
