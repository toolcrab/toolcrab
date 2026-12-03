//! Test helpers shared by the service and feature tests.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use toolcrab_platform::{
    AppId, BackupExclusionError, Pasteboard, PasteboardContent, PasteboardRead, RichText,
};

/// A pasteboard the test controls. Clones share the same state: (change count, content), and
/// the log of reads and writes.
#[derive(Clone)]
pub(crate) struct FakePasteboard(
    pub(crate) Arc<Mutex<(i64, PasteboardRead)>>,
    Arc<Mutex<Log>>,
);

#[derive(Default)]
struct Log {
    /// The change count at the latest read.
    read_at: Option<i64>,
    /// The content reads as `Empty` yet is there (see `copy_unreadable`).
    unreadable: bool,
    /// Every write: its content and whether it was marked concealed.
    writes: Vec<(PasteboardContent, bool)>,
    /// What `frontmost_app` answers, and the steps it takes next (see `polls`).
    front: Option<AppId>,
    steps: VecDeque<(Option<AppId>, Option<PasteboardRead>)>,
    /// The last `put_back`: the change count right after it and its content.
    put_back: Option<(i64, PasteboardContent, RichText)>,
}

impl FakePasteboard {
    pub(crate) fn new() -> Self {
        Self(
            Arc::new(Mutex::new((0, PasteboardRead::Empty))),
            Arc::default(),
        )
    }

    /// Simulates a copy: bumps the change count and sets the content (`Empty`: the pasteboard
    /// was cleared and holds nothing).
    pub(crate) fn copy(&self, read: PasteboardRead) {
        self.put(read, false);
    }

    /// Simulates a copy of content Toolcrab cannot read (a proprietary type, a file promise):
    /// it reads as `Empty`, yet the pasteboard is not empty.
    pub(crate) fn copy_unreadable(&self) {
        self.put(PasteboardRead::Empty, true);
    }

    fn put(&self, read: PasteboardRead, unreadable: bool) {
        let mut state = self.0.lock().unwrap();
        state.0 += 1;
        state.1 = read;
        self.1.lock().unwrap().unreadable = unreadable;
    }

    pub(crate) fn copy_text(&self, text: &str) {
        self.copy(content(PasteboardContent::Text(text.into())));
    }

    /// What the pasteboard holds now.
    pub(crate) fn current(&self) -> PasteboardRead {
        self.0.lock().unwrap().1.clone()
    }

    pub(crate) fn set_count(&self, count: i64) {
        self.0.lock().unwrap().0 = count;
    }

    /// Waits (2 s at most) until the current copy has been read; false when it was not.
    pub(crate) fn wait_read(&self) -> bool {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let count = self.0.lock().unwrap().0;
            if self.1.lock().unwrap().read_at == Some(count) {
                return true;
            }
            if Instant::now() > deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Every write so far: its content and whether it was marked concealed.
    pub(crate) fn writes(&self) -> Vec<(PasteboardContent, bool)> {
        self.1.lock().unwrap().writes.clone()
    }

    /// Scripts the next polls, one step each: the app in front at that poll and a copy made
    /// right before it. The watcher asks for the front app before the change count, so a
    /// step's copy is seen by the poll whose front app the step sets. The last front app stays.
    pub(crate) fn polls(&self, steps: &[(Option<&str>, Option<PasteboardRead>)]) {
        let mut log = self.1.lock().unwrap();
        log.steps.extend(
            steps
                .iter()
                .map(|(app, copy)| (app.map(AppId::from), copy.clone())),
        );
    }

    /// Waits (2 s at most) until every scripted step was taken and its copy read.
    pub(crate) fn wait_polls(&self) -> bool {
        let deadline = Instant::now() + Duration::from_secs(2);
        while !self.1.lock().unwrap().steps.is_empty() {
            if Instant::now() > deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        self.wait_read()
    }
}

impl Pasteboard for FakePasteboard {
    fn change_count(&self) -> i64 {
        self.0.lock().unwrap().0
    }

    fn read(&self) -> Result<PasteboardRead> {
        let state = self.0.lock().unwrap();
        self.1.lock().unwrap().read_at = Some(state.0);
        Ok(state.1.clone())
    }

    fn is_empty(&self) -> bool {
        let state = self.0.lock().unwrap();
        state.1 == PasteboardRead::Empty && !self.1.lock().unwrap().unreadable
    }

    fn frontmost_app(&self) -> Option<AppId> {
        // Copy before the step leaves the queue, so `wait_polls` never sees it gone uncopied.
        let step = self.1.lock().unwrap().steps.front().cloned();
        let Some((app, copy)) = step else {
            return self.1.lock().unwrap().front.clone();
        };
        if let Some(copy) = copy {
            self.copy(copy);
        }
        let mut log = self.1.lock().unwrap();
        log.steps.pop_front();
        log.front = app;
        log.front.clone()
    }

    /// Like a real write: the content is replaced and the change count goes up, and the
    /// written content carries no source app (and formatting only with text). A concealed
    /// write reads back as `Concealed`, as the real pasteboard's does.
    fn write(&self, written: &PasteboardContent, rich: &RichText, concealed: bool) -> Result<()> {
        self.1
            .lock()
            .unwrap()
            .writes
            .push((written.clone(), concealed));
        if concealed {
            self.copy(PasteboardRead::Concealed);
            return Ok(());
        }
        let rich = match written {
            PasteboardContent::Text(_) => rich.clone(),
            _ => RichText::default(),
        };
        self.copy(PasteboardRead::Content {
            content: written.clone(),
            source_app: None,
            rich,
        });
        Ok(())
    }

    fn clear(&self) -> Result<()> {
        self.copy(PasteboardRead::Empty);
        Ok(())
    }

    /// Like the system's, recorded in this fake only, so tests running at once never share it.
    fn put_back(&self, content: &PasteboardContent, rich: &RichText) -> Result<()> {
        self.write(content, rich, true)?;
        self.1.lock().unwrap().put_back =
            Some((self.change_count(), content.clone(), rich.clone()));
        Ok(())
    }

    fn put_back_content(&self, count: i64) -> Option<(PasteboardContent, RichText)> {
        let log = self.1.lock().unwrap();
        log.put_back
            .as_ref()
            .filter(|(at, ..)| *at == count)
            .map(|(_, content, rich)| (content.clone(), rich.clone()))
    }
}

/// Text copied in the app `app`.
pub(crate) fn text_from(text: &str, app: &str) -> PasteboardRead {
    PasteboardRead::Content {
        content: PasteboardContent::Text(text.into()),
        source_app: Some(app.into()),
        rich: Default::default(),
    }
}

/// Content without a source app.
pub(crate) fn content(content: PasteboardContent) -> PasteboardRead {
    PasteboardRead::Content {
        content,
        source_app: None,
        rich: Default::default(),
    }
}

/// Stands in for `toolcrab_platform::exclude_from_backup`: records every folder it is asked
/// to exclude (and whether that folder existed then) and gives `answer`.
#[derive(Clone)]
pub(crate) struct FakeBackup {
    asked: Arc<Mutex<Vec<(PathBuf, bool)>>>,
    answer: Result<(), BackupExclusionError>,
}

impl FakeBackup {
    pub(crate) fn answering(answer: Result<(), BackupExclusionError>) -> Self {
        Self {
            asked: Arc::default(),
            answer,
        }
    }

    pub(crate) fn exclude(
        &self,
    ) -> impl FnOnce(&Path) -> Result<(), BackupExclusionError> + Send + 'static {
        let fake = self.clone();
        move |dir| {
            fake.asked
                .lock()
                .unwrap()
                .push((dir.to_path_buf(), dir.is_dir()));
            fake.answer.clone()
        }
    }

    /// Every folder asked for so far, with whether it existed at the time.
    pub(crate) fn asked(&self) -> Vec<(PathBuf, bool)> {
        self.asked.lock().unwrap().clone()
    }
}

/// An exclusion that always succeeds, for tests about something else.
pub(crate) fn excluded(_: &Path) -> Result<(), BackupExclusionError> {
    Ok(())
}
