//! Test helpers shared by the service and feature tests.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use toolcrab_platform::{
    AppId, BackupExclusionError, Pasteboard, PasteboardContent, PasteboardRead, PasteboardSnapshot,
    RichText,
};

/// How long a test waits for something it expects before it fails: reached only by a hang,
/// never by a slow or loaded machine.
pub(crate) const PATIENCE: Duration = Duration::from_secs(30);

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
    /// How often `frontmost_app` was asked: once at each of the watcher's polls.
    fronts_asked: u64,
    steps: VecDeque<(Option<AppId>, Option<PasteboardRead>)>,
    /// The last `put_back`: the change count right after it and its content.
    put_back: Option<(i64, PasteboardContent, RichText)>,
    /// The raw types of the current content, when a test set them (`copy_raw`).
    raw: Option<PasteboardSnapshot>,
    /// What each snapshot taken stood for, by its index (`snapshot`).
    snapshots: Vec<(PasteboardSnapshot, PasteboardRead, bool)>,
    /// Every `write_snapshot`: what it wrote and whether concealed.
    snapshot_writes: Vec<(PasteboardSnapshot, bool)>,
    /// How the next `write` fails (see `fail_next_write`).
    fail_write: Option<bool>,
    /// How far each write raises the change count beyond one (see `raise_writes_by`).
    write_extra: i64,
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

    /// Simulates a copy of `read` whose raw types are `raw` (Excel's formats beside its text).
    pub(crate) fn copy_raw(&self, read: PasteboardRead, raw: PasteboardSnapshot) {
        self.put(read, false);
        self.1.lock().unwrap().raw = Some(raw);
    }

    fn put(&self, read: PasteboardRead, unreadable: bool) {
        let mut state = self.0.lock().unwrap();
        state.0 += 1;
        state.1 = read;
        let mut log = self.1.lock().unwrap();
        log.unreadable = unreadable;
        log.raw = None;
    }

    /// Every `write_snapshot` so far: what it wrote and whether concealed.
    pub(crate) fn snapshot_writes(&self) -> Vec<(PasteboardSnapshot, bool)> {
        self.1.lock().unwrap().snapshot_writes.clone()
    }

    /// The next `write` fails: with `changed`, after it put the plain text on (as a macOS write
    /// whose formatting failed); else before it touched the pasteboard.
    pub(crate) fn fail_next_write(&self, changed: bool) {
        self.1.lock().unwrap().fail_write = Some(changed);
    }

    /// Each later `write` raises the change count by `rise` (at least one), as a Windows write
    /// does with its several formats.
    pub(crate) fn raise_writes_by(&self, rise: i64) {
        self.1.lock().unwrap().write_extra = rise.max(1) - 1;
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

    /// Waits (`PATIENCE` at most) until the current copy has been read; false when it was not.
    pub(crate) fn wait_read(&self) -> bool {
        let deadline = Instant::now() + PATIENCE;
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

    /// Waits (`PATIENCE` at most) until the watcher finished a whole poll begun after this
    /// call, so it dealt with what the pasteboard holds now; false when it did not.
    pub(crate) fn wait_poll(&self) -> bool {
        let asked = || self.1.lock().unwrap().fronts_asked;
        // The first ask may precede the watcher's first poll; a poll is over once the next began.
        let enough = asked() + 3;
        let deadline = Instant::now() + PATIENCE;
        while asked() < enough {
            if Instant::now() > deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        true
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

    /// Waits (`PATIENCE` at most) until every scripted step was taken and its copy read.
    pub(crate) fn wait_polls(&self) -> bool {
        let deadline = Instant::now() + PATIENCE;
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
        let step = {
            let mut log = self.1.lock().unwrap();
            log.fronts_asked += 1;
            log.steps.front().cloned()
        };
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

    /// Like a real write: the content is replaced and the change count goes up (by one unless
    /// `raise_writes_by` says otherwise), and the
    /// written content carries no source app (and formatting only with text). A concealed
    /// write reads back as `Concealed`, as the real pasteboard's does.
    fn write(&self, written: &PasteboardContent, rich: &RichText, concealed: bool) -> Result<()> {
        self.1
            .lock()
            .unwrap()
            .writes
            .push((written.clone(), concealed));
        let failing = self.1.lock().unwrap().fail_write.take();
        if let Some(changed) = failing {
            if changed {
                self.copy(content(written.clone()));
            }
            anyhow::bail!("the write failed");
        }
        let read = if concealed {
            PasteboardRead::Concealed
        } else {
            PasteboardRead::Content {
                content: written.clone(),
                source_app: None,
                rich: match written {
                    PasteboardContent::Text(_) => rich.clone(),
                    _ => RichText::default(),
                },
            }
        };
        self.copy(read);
        let extra = self.1.lock().unwrap().write_extra;
        self.0.lock().unwrap().0 += extra;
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

    /// The raw types a test set, else one made-up type per content that `write_snapshot` turns
    /// back into it; nothing for an empty pasteboard.
    fn snapshot(&self, cap: usize) -> Result<Option<PasteboardSnapshot>> {
        let read = self.current();
        let empty = self.is_empty();
        let mut log = self.1.lock().unwrap();
        let snapshot = match &log.raw {
            Some(raw) => raw.clone(),
            None if empty => PasteboardSnapshot::default(),
            None => PasteboardSnapshot {
                items: vec![vec![(
                    format!("test.snapshot.{}", log.snapshots.len()),
                    Vec::new(),
                )]],
            },
        };
        if snapshot.bytes() > cap {
            return Ok(None);
        }
        let unreadable = log.unreadable;
        log.snapshots.push((snapshot.clone(), read, unreadable));
        Ok(Some(snapshot))
    }

    /// Concealed it reads as `Concealed`; else as the content its snapshot stood for.
    fn write_snapshot(&self, snapshot: &PasteboardSnapshot, concealed: bool) -> Result<()> {
        let stood_for = {
            let mut log = self.1.lock().unwrap();
            log.snapshot_writes.push((snapshot.clone(), concealed));
            log.snapshots
                .iter()
                .rev()
                .find(|(taken, ..)| taken == snapshot)
                .map(|(_, read, unreadable)| (read.clone(), *unreadable))
        };
        let (read, unreadable) = match (concealed, stood_for) {
            (false, Some(stood_for)) => stood_for,
            _ => (PasteboardRead::Concealed, false),
        };
        self.put(read, unreadable);
        self.1.lock().unwrap().raw = Some(snapshot.clone());
        Ok(())
    }

    /// Like the system's, recorded in this fake only (see `put_back`).
    fn restore_snapshot(
        &self,
        earlier: &PasteboardSnapshot,
        readable: Option<(&PasteboardContent, &RichText)>,
        count: i64,
    ) -> Result<bool> {
        if self.change_count() != count {
            return Ok(false);
        }
        if earlier.items.is_empty() {
            self.clear()?;
            return Ok(true);
        }
        self.write_snapshot(earlier, true)?;
        let at = self.change_count();
        self.1.lock().unwrap().put_back =
            readable.map(|(content, rich)| (at, content.clone(), rich.clone()));
        Ok(true)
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
