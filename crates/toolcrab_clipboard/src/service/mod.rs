//! The clipboard history service: a background thread that watches the pasteboard, records
//! new copies into the history and saves it. No UI.

pub mod apps;
mod content;
pub mod formatting;
mod history;
mod search;
mod secrets;
mod store;

pub use apps::{AppRule, AppRules};
pub use history::{Entry, EntryKind, MAX_UNPINNED, RichFiles};
pub use search::matches;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use toolcrab_core::notice::{Glyph, Notice, Notifier};
use toolcrab_platform::{Pasteboard, PasteboardContent, PasteboardRead, RichText};

use history::{History, Taken};
use store::Store;

/// Called after the history changed, on the thread that changed it (the service thread for
/// new copies and the initial load, the caller's thread for pin / delete / clear).
pub type OnChange = Arc<dyn Fn() + Send + Sync>;

/// Called after one app's rule changed (`None`: the rule was removed), on the caller's thread.
pub type OnRuleChange = Arc<dyn Fn(&str, Option<AppRule>) + Send + Sync>;

/// An entry removed by "never save from its app", kept with its files until the undo ends.
struct Pending {
    taken: Taken,
    app: String,
}

/// The history as readers see it. One `Shared` lives as long as the feature; a running
/// service fills it, a stopping one empties it.
#[derive(Default)]
pub struct Shared {
    history: Mutex<History>,
    /// The history directory while a service runs.
    dir: Mutex<Option<PathBuf>>,
    /// False when a broken `history.json` could not be moved aside: saving would overwrite it.
    save_enabled: AtomicBool,
    on_change: Mutex<Option<OnChange>>,
    /// The pasteboard change count right after Toolcrab's own last write (see `own_write`).
    own_write: Mutex<Option<i64>>,
    notifier: Mutex<Notifier>,
    /// Per-app rules; they outlive a stopped service, as the config does.
    rules: Mutex<AppRules>,
    on_rule_change: Mutex<Option<OnRuleChange>>,
    pending: Mutex<Option<Pending>>,
}

/// The kind of the "Copied" notice on the closed island.
pub const COPIED_NOTICE: &str = "clipboard.copied";

/// A very short hint of what was copied, never the content (the screen may be shared).
pub fn copied_hint(kind: &EntryKind) -> String {
    match kind {
        EntryKind::Text { .. } => "Text".into(),
        EntryKind::Link { .. } => "Link".into(),
        EntryKind::Image { .. } => "Image".into(),
        EntryKind::Files { paths } if paths.len() == 1 => "1 file".into(),
        EntryKind::Files { paths } => format!("{} files", paths.len()),
    }
}

pub fn copied_notice(kind: &EntryKind) -> Notice {
    Notice::new(COPIED_NOTICE, Glyph::Clipboard, "Copied").detail(copied_hint(kind))
}

impl Shared {
    /// A copy of the current entries: pinned first, then newest first.
    pub fn entries(&self) -> Vec<Entry> {
        lock(&self.history).entries()
    }

    /// Where the PNG of an image entry is stored, while the service runs.
    pub fn image_path(&self, file: &str) -> Option<PathBuf> {
        let dir = lock(&self.dir).clone()?;
        Some(Store::new(dir).image_path(file))
    }

    /// Where a formatting file (`RichFiles` name) is stored, while the service runs.
    pub fn rich_path(&self, name: &str) -> Option<PathBuf> {
        let dir = lock(&self.dir).clone()?;
        Store::new(dir).rich_path(name)
    }

    /// Where the "Copied" notice goes.
    pub fn set_notifier(&self, notifier: Notifier) {
        *lock(&self.notifier) = notifier;
    }

    /// Runs `write` (Toolcrab writing the pasteboard) and remembers the change count after it,
    /// so the watcher records that copy without a "Copied" notice. The watcher waits for the
    /// lock, so it cannot see the new count before it is remembered.
    pub fn own_write<R>(&self, pasteboard: &dyn Pasteboard, write: impl FnOnce() -> R) -> R {
        let mut own = lock(&self.own_write);
        let result = write();
        *own = Some(pasteboard.change_count());
        result
    }

    fn is_own_write(&self, count: i64) -> bool {
        *lock(&self.own_write) == Some(count)
    }

    /// Sets the callback for history changes, replacing an earlier one.
    pub fn set_on_change(&self, on_change: OnChange) {
        *lock(&self.on_change) = Some(on_change);
    }

    /// Must be called without holding the history lock: the callback may read entries.
    fn notify(&self) {
        let on_change = lock(&self.on_change).clone();
        if let Some(on_change) = on_change {
            on_change();
        }
    }

    /// A copy of the per-app rules.
    pub fn app_rules(&self) -> AppRules {
        lock(&self.rules).clone()
    }

    /// Replaces every rule (read from the config) without reporting a change.
    pub fn set_app_rules(&self, rules: AppRules) {
        *lock(&self.rules) = rules;
    }

    /// Sets or removes (`None`) the rule of one app; applies to the next copy. Reports the
    /// change when it is one.
    pub fn set_app_rule(&self, app: &str, rule: Option<AppRule>) {
        let before = {
            let mut rules = lock(&self.rules);
            match rule {
                Some(rule) => rules.insert(app.to_string(), rule),
                None => rules.remove(app),
            }
        };
        if before == rule {
            return;
        }
        let on_rule_change = lock(&self.on_rule_change).clone();
        if let Some(on_rule_change) = on_rule_change {
            on_rule_change(app, rule);
        }
    }

    /// Sets the callback for rule changes, replacing an earlier one.
    pub fn set_on_rule_change(&self, on_rule_change: OnRuleChange) {
        *lock(&self.on_rule_change) = Some(on_rule_change);
    }

    fn saves_from(&self, source_app: Option<&str>) -> bool {
        apps::saves_from(&lock(&self.rules), source_app)
    }

    fn store(&self) -> Result<Store> {
        match lock(&self.dir).clone() {
            Some(dir) => Ok(Store::new(dir)),
            None => anyhow::bail!("the clipboard is not running"),
        }
    }

    /// "Never save from this app": takes entry `id` out of the history (its files stay until
    /// `finish_never_save`, so `undo_never_save` can bring it back exactly) and sets the app's
    /// rule to `Never`. An earlier pending undo is finished first. The app's bundle id, or
    /// `None` (nothing changed) when there is no such entry or it has no source app.
    pub fn never_save(&self, id: &str) -> Result<Option<String>> {
        self.finish_never_save();
        let store = self.store()?;
        let taken = {
            let mut history = lock(&self.history);
            let Some(app) = history
                .in_copy_order()
                .iter()
                .find(|entry| entry.id == id)
                .and_then(|entry| entry.source_app.clone())
            else {
                return Ok(None);
            };
            let Some(taken) = history.take(id) else {
                return Ok(None);
            };
            save(self, &store, &history)?;
            Pending { taken, app }
        };
        let app = taken.app.clone();
        *lock(&self.pending) = Some(taken);
        self.set_app_rule(&app, Some(AppRule::Never));
        self.notify();
        Ok(Some(app))
    }

    /// Undoes the last `never_save`: the entry returns to its place (unless the same content
    /// was copied again meanwhile; then only its files go) and the rule is removed. False when
    /// there is nothing to undo.
    pub fn undo_never_save(&self) -> Result<bool> {
        let Some(Pending { taken, app }) = lock(&self.pending).take() else {
            return Ok(false);
        };
        let store = self.store()?;
        let restored = {
            let mut history = lock(&self.history);
            let restored = match history.put_back(taken) {
                Ok(orphans) => {
                    store.delete_files(&orphans);
                    true
                }
                Err(entry) => {
                    store.delete_files(&entry.owned_files());
                    false
                }
            };
            save(self, &store, &history)?;
            restored
        };
        self.set_app_rule(&app, None);
        self.notify();
        Ok(restored)
    }

    /// Ends the undo of the last `never_save`: its entry's files are deleted.
    pub fn finish_never_save(&self) {
        let Some(Pending { taken, .. }) = lock(&self.pending).take() else {
            return;
        };
        if let Ok(store) = self.store() {
            store.delete_files(&taken.entry.owned_files());
        }
    }
}

/// Runs while it exists; dropping it stops the thread, waits for it and empties `Shared`.
pub struct ClipboardService {
    shared: Arc<Shared>,
    store: Store,
    // Dropping the sender wakes the thread at once, so stop never waits a poll interval.
    stop: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl ClipboardService {
    /// Starts watching `pasteboard`, keeping the history in `dir` and publishing it in
    /// `shared`. Checks for a new copy every `poll_interval`. What is on the pasteboard right
    /// now is not recorded. The saved history is loaded on the service thread, so `entries`
    /// can be empty briefly.
    pub fn start(
        pasteboard: Box<dyn Pasteboard>,
        dir: PathBuf,
        poll_interval: Duration,
        shared: Arc<Shared>,
    ) -> Self {
        let (stop, stopped) = mpsc::channel();
        let start_count = pasteboard.change_count();
        let store = Store::new(dir.clone());
        *lock(&shared.dir) = Some(dir);
        shared.save_enabled.store(true, Ordering::SeqCst);
        let worker = Worker {
            pasteboard,
            store: store.clone(),
            shared: shared.clone(),
        };
        let thread = thread::spawn(move || worker.run(start_count, poll_interval, stopped));
        Self {
            shared,
            store,
            stop: Some(stop),
            thread: Some(thread),
        }
    }

    /// A copy of the current entries: pinned first, then newest first.
    pub fn entries(&self) -> Vec<Entry> {
        self.shared.entries()
    }

    /// Where the PNG of an image entry (`EntryKind::Image::file`) is stored.
    pub fn image_path(&self, file: &str) -> PathBuf {
        self.store.image_path(file)
    }

    /// The stored formatting of `entry` (a flavour whose file cannot be read is left out).
    pub fn rich_text(&self, entry: &Entry) -> RichText {
        let Some(rich) = &entry.rich else {
            return RichText::default();
        };
        let read = |name: &Option<String>| {
            let path = self.store.rich_path(name.as_deref()?)?;
            std::fs::read(&path)
                .map_err(|error| eprintln!("toolcrab: cannot read {}: {error}", path.display()))
                .ok()
        };
        RichText {
            rtf: read(&rich.rtf),
            html: read(&rich.html),
        }
    }

    /// The per-app rules (see `Shared::app_rules`).
    pub fn app_rules(&self) -> AppRules {
        self.shared.app_rules()
    }

    /// Sets or removes one app's rule (see `Shared::set_app_rule`).
    pub fn set_app_rule(&self, app: &str, rule: Option<AppRule>) {
        self.shared.set_app_rule(app, rule);
    }

    /// Pins or unpins an entry and saves. False when there is no entry with `id`.
    pub fn set_pinned(&self, id: &str, pinned: bool) -> Result<bool> {
        let changed =
            self.change(|history| history.set_pinned(id, pinned).map(|orphans| ((), orphans)))?;
        Ok(changed.is_some())
    }

    /// Deletes an entry (and its image) and saves. False when there is no entry with `id`.
    pub fn delete(&self, id: &str) -> Result<bool> {
        let changed = self.change(|history| history.delete(id).map(|orphans| ((), orphans)))?;
        Ok(changed.is_some())
    }

    /// Removes unpinned entries, or all when `all`, and saves. Returns how many went.
    pub fn clear(&self, all: bool) -> Result<usize> {
        let removed = self.change(|history| Some(history.clear(all)))?;
        Ok(removed.unwrap_or(0))
    }

    /// Applies `apply`; when it changed something (`Some((result, orphans))`), deletes the
    /// orphan images, saves and notifies.
    fn change<R>(
        &self,
        apply: impl FnOnce(&mut History) -> Option<(R, Vec<String>)>,
    ) -> Result<Option<R>> {
        let result = {
            let mut history = lock(&self.shared.history);
            let Some((result, orphans)) = apply(&mut history) else {
                return Ok(None);
            };
            self.store.delete_files(&orphans);
            save(&self.shared, &self.store, &history)?;
            result
        };
        self.shared.notify();
        Ok(Some(result))
    }
}

impl Drop for ClipboardService {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        self.shared.finish_never_save();
        *lock(&self.shared.history) = History::default();
        *lock(&self.shared.dir) = None;
        self.shared.notify();
    }
}

/// A panic on another thread must not make every later reader panic too.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Saves while the caller holds the history lock, so two writers never interleave their
/// writes (both use the same temp file).
fn save(shared: &Shared, store: &Store, history: &History) -> Result<()> {
    if shared.save_enabled.load(Ordering::SeqCst) {
        store.save(history.in_copy_order())?;
    }
    Ok(())
}

/// Everything the service thread owns.
struct Worker {
    pasteboard: Box<dyn Pasteboard>,
    store: Store,
    shared: Arc<Shared>,
}

impl Worker {
    fn run(self, start_count: i64, poll_interval: Duration, stopped: mpsc::Receiver<()>) {
        match self.store.load() {
            Ok(entries) => *lock(&self.shared.history) = History::from_entries(entries),
            Err(error) => {
                eprintln!("toolcrab: clipboard history starts empty: {error:#}");
                let can_save = !self.store.has_history_file();
                self.shared.save_enabled.store(can_save, Ordering::SeqCst);
            }
        }
        self.shared.notify();

        let mut last_count = start_count;
        loop {
            match stopped.recv_timeout(poll_interval) {
                Err(RecvTimeoutError::Timeout) => {}
                Ok(()) | Err(RecvTimeoutError::Disconnected) => return,
            }
            // Compare for inequality: the count also goes down when the pasteboard server
            // restarts.
            let count = self.pasteboard.change_count();
            if count == last_count {
                continue;
            }
            last_count = count;
            let own = self.shared.is_own_write(count);
            match self.record(own) {
                Ok(Some(kind)) => {
                    self.shared.notify();
                    if !own {
                        lock(&self.shared.notifier).notice(copied_notice(&kind));
                    }
                }
                Ok(None) => {}
                Err(error) => eprintln!("toolcrab: clipboard copy not recorded: {error:#}"),
            }
        }
    }

    /// Reads the pasteboard and stores the copy if it passes the limits and the secrets
    /// filter. The kind of the stored copy when the history changed. `own`: Toolcrab wrote
    /// it (choosing an entry), so an existing entry keeps its formatting.
    fn record(&self, own: bool) -> Result<Option<EntryKind>> {
        let PasteboardRead::Content {
            content,
            source_app,
            rich,
        } = self.pasteboard.read()?
        else {
            return Ok(None);
        };
        // Toolcrab's own write names no source: the frontmost app did not copy it.
        let source_app = if own { None } else { source_app };
        if !self.shared.saves_from(source_app.as_deref()) {
            return Ok(None);
        }
        let id = uuid::Uuid::new_v4().to_string();
        let Some(kind) = content::kind_for(&content, &id) else {
            return Ok(None);
        };
        if let (Some(file), PasteboardContent::Image(png)) = (kind.image_file(), &content) {
            self.store.write_image(file, png)?;
        }
        let rich = if own {
            None
        } else {
            self.store_rich(&kind, &rich)
        };
        let entry = Entry {
            id,
            kind: kind.clone(),
            created_at: unix_now(),
            pinned: false,
            source_app,
            rich,
        };
        let mut history = lock(&self.shared.history);
        let orphans = if own {
            history.add_own(entry)
        } else {
            history.add(entry)
        };
        self.store.delete_files(&orphans);
        save(&self.shared, &self.store, &history)?;
        Ok(Some(kind))
    }
}

impl Worker {
    /// Writes the formatting of a text or link copy to `rich/`; a flavour that cannot be
    /// written is dropped (the entry stays plain rather than being lost).
    fn store_rich(&self, kind: &EntryKind, rich: &RichText) -> Option<RichFiles> {
        if !matches!(kind, EntryKind::Text { .. } | EntryKind::Link { .. }) || rich.is_empty() {
            return None;
        }
        let stem = uuid::Uuid::new_v4().to_string();
        let write = |bytes: &Option<Vec<u8>>, extension: &str| {
            let bytes = bytes.as_ref()?;
            let name = format!("{stem}.{extension}");
            match self.store.write_rich(&name, bytes) {
                Ok(()) => Some(name),
                Err(error) => {
                    eprintln!("toolcrab: clipboard formatting not kept: {error:#}");
                    None
                }
            }
        };
        let files = RichFiles {
            rtf: write(&rich.rtf, "rtf"),
            html: write(&rich.html, "html"),
        };
        (files != RichFiles::default()).then_some(files)
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_dir;
    use crate::test_support::{FakePasteboard, content, text_from};
    use std::fs;
    use std::time::Instant;

    const POLL: Duration = Duration::from_millis(5);

    fn start(pasteboard: &FakePasteboard, dir: &std::path::Path) -> ClipboardService {
        ClipboardService::start(
            Box::new(pasteboard.clone()),
            dir.to_path_buf(),
            POLL,
            Arc::default(),
        )
    }

    /// Waits up to 2 s until `done` holds for the entries; returns the last entries seen.
    fn wait_for(service: &ClipboardService, done: impl Fn(&[Entry]) -> bool) -> Vec<Entry> {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let entries = service.entries();
            if done(&entries) || Instant::now() > deadline {
                return entries;
            }
            thread::sleep(POLL);
        }
    }

    #[test]
    fn the_copied_hint_names_the_kind_never_the_content() {
        let text = EntryKind::Text {
            text: "private words".into(),
        };
        assert_eq!(copied_hint(&text), "Text");
        let link = EntryKind::Link {
            url: "https://example.com".into(),
        };
        assert_eq!(copied_hint(&link), "Link");
        let image = EntryKind::Image {
            file: "a.png".into(),
            sha256: String::new(),
            width: None,
            height: None,
        };
        assert_eq!(copied_hint(&image), "Image");
        let files = |count: usize| EntryKind::Files {
            paths: (0..count)
                .map(|index| PathBuf::from(format!("/tmp/{index}")))
                .collect(),
        };
        assert_eq!(copied_hint(&files(0)), "0 files");
        assert_eq!(copied_hint(&files(1)), "1 file");
        assert_eq!(copied_hint(&files(2)), "2 files");
        assert_eq!(copied_hint(&files(120)), "120 files");
        let notice = copied_notice(&text);
        assert_eq!(
            (notice.kind, notice.glyph, notice.text.as_str()),
            (COPIED_NOTICE, Glyph::Clipboard, "Copied")
        );
        assert!(!format!("{notice:?}").contains("private"));
    }

    /// Lets the service poll a few times, for checks that something did NOT happen.
    fn settle() {
        thread::sleep(POLL * 20);
    }

    fn texts(entries: &[Entry]) -> Vec<String> {
        entries
            .iter()
            .map(|entry| match &entry.kind {
                EntryKind::Text { text } => text.clone(),
                EntryKind::Link { url } => url.clone(),
                other => format!("{other:?}"),
            })
            .collect()
    }

    fn saved_texts(dir: &std::path::Path) -> Vec<String> {
        let json: serde_json::Value =
            serde_json::from_slice(&fs::read(dir.join("history.json")).unwrap()).unwrap();
        json["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["kind"]["text"].as_str().unwrap_or("?").to_string())
            .collect()
    }

    #[test]
    fn new_text_is_recorded_and_saved() {
        let dir = test_dir("svc-new");
        let pasteboard = FakePasteboard::new();
        let service = start(&pasteboard, &dir);
        pasteboard.copy(PasteboardRead::Content {
            content: PasteboardContent::Text("hello".into()),
            source_app: Some("com.apple.Notes".into()),
            rich: Default::default(),
        });
        let entries = wait_for(&service, |e| !e.is_empty());
        assert_eq!(texts(&entries), ["hello"]);
        assert_eq!(entries[0].source_app.as_deref(), Some("com.apple.Notes"));
        assert!(!entries[0].pinned);
        assert!(entries[0].created_at > 1_700_000_000);
        drop(service);
        assert_eq!(saved_texts(&dir), ["hello"]);
    }

    #[test]
    fn content_present_at_start_is_not_recorded() {
        let dir = test_dir("svc-initial");
        let pasteboard = FakePasteboard::new();
        pasteboard.copy_text("was already there");
        let service = start(&pasteboard, &dir);
        settle();
        assert_eq!(service.entries(), []);
        assert!(!dir.join("history.json").exists());
    }

    #[test]
    fn unchanged_count_is_not_read_again() {
        let dir = test_dir("svc-unchanged");
        let pasteboard = FakePasteboard::new();
        let service = start(&pasteboard, &dir);
        pasteboard.copy_text("a");
        wait_for(&service, |e| e.len() == 1);
        // Same count, different content: a real pasteboard never does this, so it proves the
        // service only reads on a count change.
        pasteboard.0.lock().unwrap().1 = content(PasteboardContent::Text("b".into()));
        settle();
        assert_eq!(texts(&service.entries()), ["a"]);
    }

    #[test]
    fn count_going_down_counts_as_a_change() {
        let dir = test_dir("svc-count-down");
        let pasteboard = FakePasteboard::new();
        pasteboard.set_count(100);
        let service = start(&pasteboard, &dir);
        {
            let mut state = pasteboard.0.lock().unwrap();
            state.0 = 1;
            state.1 = content(PasteboardContent::Text("after restart".into()));
        }
        let entries = wait_for(&service, |e| !e.is_empty());
        assert_eq!(texts(&entries), ["after restart"]);
    }

    #[test]
    fn duplicate_moves_to_top_keeping_its_id() {
        let dir = test_dir("svc-duplicate");
        let pasteboard = FakePasteboard::new();
        let service = start(&pasteboard, &dir);
        for text in ["a", "b", "c"] {
            pasteboard.copy_text(text);
            wait_for(&service, |e| {
                texts(e).first().map(String::as_str) == Some(text)
            });
        }
        let id_of_b = service.entries()[1].id.clone();
        pasteboard.copy_text(" b ");
        let entries = wait_for(&service, |e| texts(e) == ["b", "c", "a"]);
        assert_eq!(texts(&entries), ["b", "c", "a"]);
        assert_eq!(entries[0].id, id_of_b);
    }

    #[test]
    fn concealed_copy_is_skipped() {
        let dir = test_dir("svc-concealed");
        let pasteboard = FakePasteboard::new();
        let service = start(&pasteboard, &dir);
        pasteboard.copy(PasteboardRead::Concealed);
        pasteboard.copy_text("after");
        let entries = wait_for(&service, |e| !e.is_empty());
        settle();
        assert_eq!(texts(&service.entries()), ["after"], "{entries:?}");
    }

    #[test]
    fn secret_copy_is_skipped() {
        let dir = test_dir("svc-secret");
        let pasteboard = FakePasteboard::new();
        let service = start(&pasteboard, &dir);
        pasteboard.copy_text("ghp_aBcDeFgHiJkLmNoPqRsTuVwXyZ0123456789");
        settle();
        pasteboard.copy_text("after");
        wait_for(&service, |e| !e.is_empty());
        assert_eq!(texts(&service.entries()), ["after"]);
        drop(service);
        let saved = fs::read_to_string(dir.join("history.json")).unwrap();
        assert!(!saved.contains("ghp_"), "{saved}");
    }

    #[test]
    fn empty_pasteboard_is_skipped() {
        let dir = test_dir("svc-empty");
        let pasteboard = FakePasteboard::new();
        let service = start(&pasteboard, &dir);
        pasteboard.copy(PasteboardRead::Empty);
        settle();
        assert_eq!(service.entries(), []);
    }

    #[test]
    fn image_copy_writes_png_file() {
        let dir = test_dir("svc-image");
        let pasteboard = FakePasteboard::new();
        let service = start(&pasteboard, &dir);
        let png = content::tests::png_header(3, 2);
        pasteboard.copy(content(PasteboardContent::Image(png.clone())));
        let entries = wait_for(&service, |e| !e.is_empty());
        let EntryKind::Image {
            file,
            width,
            height,
            ..
        } = &entries[0].kind
        else {
            panic!("not an image: {entries:?}");
        };
        assert_eq!(file, &format!("{}.png", entries[0].id));
        assert_eq!((*width, *height), (Some(3), Some(2)));
        assert_eq!(fs::read(dir.join("images").join(file)).unwrap(), png);
    }

    #[test]
    fn duplicate_image_keeps_one_file() {
        let dir = test_dir("svc-image-dup");
        let pasteboard = FakePasteboard::new();
        let service = start(&pasteboard, &dir);
        let png = content::tests::png_header(1, 1);
        pasteboard.copy(content(PasteboardContent::Image(png.clone())));
        wait_for(&service, |e| e.len() == 1);
        pasteboard.copy_text("between");
        wait_for(&service, |e| e.len() == 2);
        pasteboard.copy(content(PasteboardContent::Image(png)));
        let entries = wait_for(&service, |e| matches!(e[0].kind, EntryKind::Image { .. }));
        assert_eq!(entries.len(), 2);
        let files: Vec<_> = fs::read_dir(dir.join("images")).unwrap().collect();
        assert_eq!(files.len(), 1);
    }

    #[test]
    fn failed_image_write_skips_the_entry_and_keeps_running() {
        let dir = test_dir("svc-image-fail");
        fs::write(dir.join("images"), b"a file where the directory should be").unwrap();
        let pasteboard = FakePasteboard::new();
        let service = start(&pasteboard, &dir);
        pasteboard.copy(content(PasteboardContent::Image(
            content::tests::png_header(1, 1),
        )));
        settle();
        pasteboard.copy_text("still works");
        let entries = wait_for(&service, |e| !e.is_empty());
        assert_eq!(texts(&entries), ["still works"]);
    }

    #[test]
    fn files_copy_is_recorded() {
        let dir = test_dir("svc-files");
        let pasteboard = FakePasteboard::new();
        let service = start(&pasteboard, &dir);
        let paths = vec![PathBuf::from("/tmp/a.txt"), PathBuf::from("/tmp/b c.txt")];
        pasteboard.copy(content(PasteboardContent::Files(paths.clone())));
        let entries = wait_for(&service, |e| !e.is_empty());
        assert_eq!(entries[0].kind, EntryKind::Files { paths });
    }

    #[test]
    fn history_survives_a_restart() {
        let dir = test_dir("svc-restart");
        let pasteboard = FakePasteboard::new();
        let first = start(&pasteboard, &dir);
        pasteboard.copy_text("one");
        wait_for(&first, |e| e.len() == 1);
        pasteboard.copy_text("two");
        let before = wait_for(&first, |e| e.len() == 2);
        drop(first);

        let second = start(&pasteboard, &dir);
        let after = wait_for(&second, |e| e.len() == 2);
        assert_eq!(after, before);
        settle();
        // The text still on the pasteboard at restart is not recorded again.
        assert_eq!(second.entries(), before);
    }

    #[test]
    fn broken_history_starts_empty_and_keeps_the_broken_file() {
        let dir = test_dir("svc-broken");
        fs::write(dir.join("history.json"), b"{ not json").unwrap();
        let pasteboard = FakePasteboard::new();
        let service = start(&pasteboard, &dir);
        pasteboard.copy_text("fresh");
        wait_for(&service, |e| !e.is_empty());
        drop(service);
        assert_eq!(
            fs::read(dir.join("history.json.broken")).unwrap(),
            b"{ not json"
        );
        assert_eq!(saved_texts(&dir), ["fresh"]);
    }

    fn start_with(
        pasteboard: &FakePasteboard,
        dir: &std::path::Path,
        shared: &Arc<Shared>,
    ) -> ClipboardService {
        ClipboardService::start(
            Box::new(pasteboard.clone()),
            dir.to_path_buf(),
            POLL,
            shared.clone(),
        )
    }

    type RuleChanges = Vec<(String, Option<AppRule>)>;

    fn never(app: &str) -> AppRules {
        [(app.to_string(), AppRule::Never)].into_iter().collect()
    }

    /// Copies `text` from `app` and waits (2 s at most) for `done`.
    fn copy_from(
        service: &ClipboardService,
        pasteboard: &FakePasteboard,
        text: &str,
        app: Option<&str>,
    ) {
        pasteboard.copy(match app {
            Some(app) => text_from(text, app),
            None => content(PasteboardContent::Text(text.into())),
        });
        wait_for(service, |e| {
            texts(e).first().map(String::as_str) == Some(text)
        });
    }

    #[test]
    fn a_never_app_is_skipped_and_other_and_unknown_apps_are_saved() {
        let dir = test_dir("svc-rule-skip");
        let pasteboard = FakePasteboard::new();
        let shared = Arc::new(Shared::default());
        shared.set_app_rules(never("com.banned"));
        let service = start_with(&pasteboard, &dir, &shared);
        pasteboard.copy(text_from("secret", "com.banned"));
        settle();
        assert_eq!(service.entries(), []);
        assert!(!dir.join("history.json").exists(), "nothing saved");
        copy_from(&service, &pasteboard, "allowed", Some("com.other"));
        copy_from(&service, &pasteboard, "unknown", None);
        pasteboard.copy(content(PasteboardContent::Image(
            content::tests::png_header(1, 1),
        )));
        settle();
        pasteboard.copy(PasteboardRead::Content {
            content: PasteboardContent::Image(content::tests::png_header(2, 2)),
            source_app: Some("com.banned".into()),
            rich: Default::default(),
        });
        settle();
        assert_eq!(service.entries().len(), 3, "the banned image is not stored");
        let images: Vec<_> = fs::read_dir(dir.join("images")).unwrap().collect();
        assert_eq!(images.len(), 1, "no image file written for the banned copy");
    }

    #[test]
    fn rules_apply_live_and_the_same_text_from_an_allowed_app_is_saved() {
        let dir = test_dir("svc-rule-live");
        let pasteboard = FakePasteboard::new();
        let shared = Arc::new(Shared::default());
        let service = start_with(&pasteboard, &dir, &shared);
        copy_from(&service, &pasteboard, "before", Some("com.app"));
        shared.set_app_rule("com.app", Some(AppRule::Never));
        pasteboard.copy(text_from("while banned", "com.app"));
        settle();
        assert_eq!(texts(&service.entries()), ["before"]);
        copy_from(&service, &pasteboard, "while banned", Some("com.allowed"));
        assert_eq!(texts(&service.entries()), ["while banned", "before"]);
        assert_eq!(
            service.entries()[0].source_app.as_deref(),
            Some("com.allowed")
        );
        shared.set_app_rule("com.app", None);
        copy_from(&service, &pasteboard, "after", Some("com.app"));
        assert_eq!(
            texts(&service.entries()),
            ["after", "while banned", "before"]
        );
    }

    #[test]
    fn rule_changes_are_reported_once_each_and_survive_a_stop() {
        let shared = Arc::new(Shared::default());
        let seen: Arc<Mutex<RuleChanges>> = Arc::default();
        let sink = seen.clone();
        shared.set_on_rule_change(Arc::new(move |app, rule| {
            sink.lock().unwrap().push((app.to_string(), rule));
        }));
        shared.set_app_rules(never("com.from-config"));
        shared.set_app_rule("com.a", Some(AppRule::Never));
        shared.set_app_rule("com.a", Some(AppRule::Never));
        shared.set_app_rule("com.a", None);
        shared.set_app_rule("com.a", None);
        shared.set_app_rule("com.from-config", None);
        assert_eq!(
            *seen.lock().unwrap(),
            [
                ("com.a".to_string(), Some(AppRule::Never)),
                ("com.a".to_string(), None),
                ("com.from-config".to_string(), None),
            ],
            "loading the config reports nothing; no change reports nothing"
        );
        let dir = test_dir("svc-rule-stop");
        shared.set_app_rule("com.kept", Some(AppRule::Never));
        drop(start_with(&FakePasteboard::new(), &dir, &shared));
        assert_eq!(shared.app_rules(), never("com.kept"));
    }

    #[test]
    fn our_own_write_is_recorded_even_when_the_frontmost_app_is_banned() {
        let dir = test_dir("svc-rule-own");
        let pasteboard = FakePasteboard::new();
        let shared = Arc::new(Shared::default());
        let service = start_with(&pasteboard, &dir, &shared);
        copy_from(&service, &pasteboard, "older", Some("com.notes"));
        copy_from(&service, &pasteboard, "newer", None);
        shared.set_app_rule("com.banned", Some(AppRule::Never));
        shared.own_write(&pasteboard, || {
            pasteboard.copy(text_from("older", "com.banned"))
        });
        let entries = wait_for(&service, |e| texts(e) == ["older", "newer"]);
        assert_eq!(texts(&entries), ["older", "newer"]);
        assert_eq!(
            entries[0].source_app.as_deref(),
            Some("com.notes"),
            "the own write names no source"
        );
    }

    /// A service with `a` (app `com.x`, oldest), `b` (pinned, rich, `com.x`), an image from
    /// `com.x` and `d` (no app, newest): shown as b, d, image, a.
    fn never_save_setup(
        name: &str,
    ) -> (
        toolcrab_core::testing::TempDir,
        FakePasteboard,
        Arc<Shared>,
        ClipboardService,
    ) {
        let dir = test_dir(name);
        let pasteboard = FakePasteboard::new();
        let shared = Arc::new(Shared::default());
        let service = start_with(&pasteboard, &dir, &shared);
        copy_from(&service, &pasteboard, "a", Some("com.x"));
        pasteboard.copy(PasteboardRead::Content {
            content: PasteboardContent::Text("b".into()),
            source_app: Some("com.x".into()),
            rich: RichText {
                rtf: Some(b"{\\rtf1 b}".to_vec()),
                html: Some(b"<b>b</b>".to_vec()),
            },
        });
        wait_for(&service, |e| e.len() == 2);
        let b = service.entries()[0].id.clone();
        service.set_pinned(&b, true).unwrap();
        pasteboard.copy(PasteboardRead::Content {
            content: PasteboardContent::Image(content::tests::png_header(3, 3)),
            source_app: Some("com.x".into()),
            rich: Default::default(),
        });
        wait_for(&service, |e| e.len() == 3);
        copy_from(&service, &pasteboard, "d", None);
        (dir, pasteboard, shared, service)
    }

    fn files_in(dir: &std::path::Path, sub: &str) -> usize {
        fs::read_dir(dir.join(sub)).map_or(0, |dir| dir.count())
    }

    fn copy_order_ids(shared: &Shared) -> Vec<String> {
        lock(&shared.history)
            .in_copy_order()
            .iter()
            .map(|e| e.id.clone())
            .collect()
    }

    #[test]
    fn never_save_takes_only_that_entry_and_undo_brings_it_back_exactly() {
        let (dir, _pasteboard, shared, _service) = never_save_setup("svc-never-undo");
        let before = shared.entries();
        let order = copy_order_ids(&shared);
        let b = before[0].clone();
        assert!(b.pinned && b.has_rich());
        assert_eq!(shared.never_save(&b.id).unwrap().as_deref(), Some("com.x"));
        assert_eq!(shared.app_rules(), never("com.x"));
        let left = shared.entries();
        assert_eq!(left.len(), 3, "the other entries of com.x stay");
        assert!(left.iter().all(|entry| entry.id != b.id));
        assert_eq!(files_in(&dir, "rich"), 2, "the files wait for the undo");

        assert!(shared.undo_never_save().unwrap());
        assert_eq!(shared.entries(), before, "same id, pin, time, formatting");
        assert_eq!(copy_order_ids(&shared), order);
        assert_eq!(files_in(&dir, "rich"), 2);
        assert_eq!(shared.app_rules(), AppRules::new(), "the rule is gone");
        assert!(!shared.undo_never_save().unwrap(), "only once");
    }

    #[test]
    fn undo_restores_the_place_among_neighbours_and_the_saved_file() {
        let (dir, _pasteboard, shared, service) = never_save_setup("svc-never-place");
        let order = copy_order_ids(&shared);
        let image = service.entries()[2].clone();
        assert!(matches!(image.kind, EntryKind::Image { .. }));
        shared.never_save(&image.id).unwrap();
        assert!(
            dir.join("images")
                .join(image.kind.image_file().unwrap())
                .exists()
        );
        shared.undo_never_save().unwrap();
        assert_eq!(copy_order_ids(&shared), order);
        let png = dir.join("images").join(image.kind.image_file().unwrap());
        assert!(png.exists(), "the image file is still there");
        drop(service);
        let saved: serde_json::Value =
            serde_json::from_slice(&fs::read(dir.join("history.json")).unwrap()).unwrap();
        let saved_ids: Vec<&str> = saved["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["id"].as_str().unwrap())
            .collect();
        assert_eq!(saved_ids, order);
    }

    #[test]
    fn after_the_undo_window_the_files_are_gone_and_undo_does_nothing() {
        let (dir, _pasteboard, shared, service) = never_save_setup("svc-never-finish");
        let b = service.entries()[0].id.clone();
        shared.never_save(&b).unwrap();
        shared.finish_never_save();
        assert_eq!(files_in(&dir, "rich"), 0);
        assert!(!shared.undo_never_save().unwrap());
        assert_eq!(shared.entries().len(), 3);
        assert_eq!(shared.app_rules(), never("com.x"), "the rule stays");
        shared.finish_never_save();
    }

    #[test]
    fn a_second_never_save_finishes_the_first() {
        let (dir, _pasteboard, shared, service) = never_save_setup("svc-never-twice");
        let entries = service.entries();
        let (b, image) = (entries[0].id.clone(), entries[2].clone());
        shared.never_save(&b).unwrap();
        shared.never_save(&image.id).unwrap();
        assert_eq!(
            files_in(&dir, "rich"),
            0,
            "the first one's files are deleted"
        );
        assert_eq!(files_in(&dir, "images"), 1, "the second one's wait");
        assert!(shared.undo_never_save().unwrap());
        let ids: Vec<String> = shared.entries().into_iter().map(|e| e.id).collect();
        assert!(ids.contains(&image.id) && !ids.contains(&b));
        assert_eq!(shared.app_rules(), AppRules::new());
    }

    #[test]
    fn stopping_the_service_finishes_a_pending_undo() {
        let (dir, _pasteboard, shared, service) = never_save_setup("svc-never-stop");
        let b = service.entries()[0].id.clone();
        shared.never_save(&b).unwrap();
        drop(service);
        assert_eq!(files_in(&dir, "rich"), 0);
        assert!(shared.undo_never_save().is_ok_and(|undone| !undone));
    }

    #[test]
    fn never_save_needs_a_known_entry_with_a_source_app() {
        let (_dir, _pasteboard, shared, service) = never_save_setup("svc-never-none");
        let without_app = service.entries()[1].clone();
        assert_eq!(without_app.source_app, None);
        assert_eq!(shared.never_save(&without_app.id).unwrap(), None);
        assert_eq!(shared.never_save("nope").unwrap(), None);
        assert_eq!(shared.entries().len(), 4, "nothing changed");
        assert!(shared.app_rules().is_empty());
        drop(service);
        assert!(shared.never_save(&without_app.id).is_err(), "not running");
    }

    #[test]
    fn undo_after_the_same_content_came_back_keeps_one_entry_and_drops_the_files() {
        let (dir, pasteboard, shared, service) = never_save_setup("svc-never-dup");
        let b = service.entries()[0].id.clone();
        shared.never_save(&b).unwrap();
        copy_from(&service, &pasteboard, "b", Some("com.other"));
        assert!(!shared.undo_never_save().unwrap());
        let found: Vec<Entry> = shared
            .entries()
            .into_iter()
            .filter(|entry| texts(std::slice::from_ref(entry)) == ["b"])
            .collect();
        assert_eq!(found.len(), 1);
        assert_ne!(found[0].id, b);
        assert_eq!(files_in(&dir, "rich"), 0);
        assert!(shared.app_rules().is_empty());
    }

    #[test]
    fn stop_is_prompt_even_with_a_long_poll_interval() {
        let dir = test_dir("svc-stop");
        let service = ClipboardService::start(
            Box::new(FakePasteboard::new()),
            dir.to_path_buf(),
            Duration::from_secs(60),
            Arc::default(),
        );
        let started = Instant::now();
        drop(service);
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "{:?}",
            started.elapsed()
        );
    }
}
