//! Downloads a catalog model with resume and checks its sha256, through `toolcrab_fetch`. `set`,
//! re-exported from `toolcrab_fetch`, keeps a model as a set of files: presence, download, state
//! and removal.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

pub use toolcrab_fetch::{
    CONNECT_TIMEOUT, DownloadError, File, Http, PROGRESS_STEP, READ_IDLE_TIMEOUT, Response,
    TextResponse, UreqHttp, set,
};

use crate::models::Model;

/// Downloads `model` into `dir` (created if missing) and returns the installed file's path;
/// `toolcrab_fetch::download` with the model's file.
pub fn download(
    model: &Model,
    dir: &Path,
    http: &dyn Http,
    cancel: &AtomicBool,
    progress: &dyn Fn(u64, u64),
) -> Result<PathBuf, DownloadError> {
    toolcrab_fetch::download(&file_of(model), dir, http, cancel, progress)
}

/// The file to download for `model`.
pub fn file_of(model: &Model) -> File<'static> {
    File {
        name: model.file,
        bytes: model.bytes,
        sha256: model.sha256,
        url: model.url,
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::fs;
    use std::io::Read;

    use super::*;
    use crate::wav::tests::TempDir;

    #[test]
    #[ignore = "downloads the Silero model from Hugging Face"]
    fn download_vad_real() {
        use crate::models::{VAD, installed};
        let http = UreqHttp::new();
        let tail = 800_000;
        let mut response = http.get(VAD.url, Some(tail)).unwrap();
        assert_eq!(response.status, 206);
        assert_eq!(response.range_start, Some(tail));
        assert_eq!(response.total, Some(VAD.bytes));
        let mut rest = Vec::new();
        response.body.read_to_end(&mut rest).unwrap();
        assert_eq!(rest.len() as u64, VAD.bytes - tail);

        let dir = TempDir::new("dl-real");
        let seen = RefCell::new(Vec::new());
        let path = download(
            &VAD,
            &dir.0,
            &http,
            &AtomicBool::new(false),
            &|done, total| seen.borrow_mut().push((done, total)),
        )
        .unwrap();
        assert_eq!(fs::metadata(&path).unwrap().len(), VAD.bytes);
        assert_eq!(installed(&dir.0), [&VAD]);
        println!(
            "installed {} ({} bytes), progress {:?}",
            path.display(),
            VAD.bytes,
            seen.borrow()
        );
    }
}
