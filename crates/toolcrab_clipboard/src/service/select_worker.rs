//! Copy on select while the clipboard runs: the selection watch, made and dropped on the main
//! thread, and a thread that reads each finished selection, asks `select_copy::decide` and
//! writes the text to the pasteboard. The selected text is never logged.

use std::sync::{Arc, Condvar, Mutex};
use std::thread;

use anyhow::Result;
use toolcrab_platform::{
    Pasteboard, PasteboardContent, PasteboardRead, RichText, SelectionEnd, SelectionRead,
    SelectionSource, SelectionWatch,
};

use super::history::History;
use super::select_copy::{self, Current, Selection, Verdict};
use super::{
    Entry, EntryKind, OwnWrite, Shared, content, copied_notice, lock, password_skipped_notice,
    save, unix_now,
};

/// Copy on select for one run of the clipboard: a reading thread from `start` on, a watch while
/// `set_watching(true)`. Main thread only; dropping it stops both without waiting for a read.
pub struct SelectionCopier {
    shared: Arc<Shared>,
    /// The one source that watches and reads.
    source: Arc<dyn SelectionSource>,
    ends: Arc<Ends>,
    watch: Option<Box<dyn SelectionWatch>>,
}

/// The newest finished selection not read yet (a newer one replaces it), and whether the
/// copier stopped.
#[derive(Default)]
struct Ends {
    state: Mutex<(Option<SelectionEnd>, bool)>,
    wake: Condvar,
}

impl Ends {
    fn put(&self, end: SelectionEnd) {
        lock(&self.state).0 = Some(end);
        self.wake.notify_one();
    }

    fn drop_waiting(&self) {
        lock(&self.state).0 = None;
    }

    fn stop(&self) {
        lock(&self.state).1 = true;
        self.wake.notify_one();
    }

    fn stopped(&self) -> bool {
        lock(&self.state).1
    }

    /// Waits for the next end; `None` once stopped.
    fn next(&self) -> Option<SelectionEnd> {
        let mut state = lock(&self.state);
        loop {
            if state.1 {
                return None;
            }
            if let Some(end) = state.0.take() {
                return Some(end);
            }
            state = self
                .wake
                .wait(state)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
    }
}

impl SelectionCopier {
    /// Starts the thread that reads from `source` and writes to `pasteboard` (one read at a
    /// time); nothing is watched until `set_watching(true)`. `shared` is the running service's.
    pub fn start(
        source: Box<dyn SelectionSource>,
        pasteboard: Box<dyn Pasteboard>,
        shared: Arc<Shared>,
    ) -> Self {
        let source: Arc<dyn SelectionSource> = Arc::from(source);
        let ends = Arc::new(Ends::default());
        let (reader, waiting, worker_shared) = (source.clone(), ends.clone(), shared.clone());
        thread::spawn(move || {
            while let Some(end) = waiting.next() {
                let read = reader.read(end);
                if waiting.stopped() {
                    return;
                }
                handle(&worker_shared, pasteboard.as_ref(), read);
            }
        });
        Self {
            shared,
            source,
            ends,
            watch: None,
        }
    }

    /// Starts (`on`) or stops watching for finished selections; stopping drops a selection
    /// waiting to be read and the permission need.
    pub fn set_watching(&mut self, on: bool) {
        if on == self.watch.is_some() {
            return;
        }
        if !on {
            self.watch = None;
            self.ends.drop_waiting();
            self.shared.set_selection_denied(false);
            return;
        }
        let ends = self.ends.clone();
        match self.source.watch(Box::new(move |end| ends.put(end))) {
            Ok(watch) => self.watch = Some(watch),
            Err(error) => log::error!("copy on select cannot watch selections: {error:#}"),
        }
    }
}

impl Drop for SelectionCopier {
    fn drop(&mut self) {
        self.watch = None;
        self.ends.stop();
        self.shared.set_selection_denied(false);
    }
}

/// What the reading thread does with one read: an error is a missing permission.
fn handle(shared: &Shared, pasteboard: &dyn Pasteboard, read: Result<Option<SelectionRead>>) {
    let selected = match read {
        Ok(selected) => {
            shared.set_selection_denied(false);
            selected
        }
        Err(error) => {
            if !shared.selection_denied() {
                log::warn!("copy on select cannot read the selection: {error:#}");
            }
            shared.set_selection_denied(true);
            return;
        }
    };
    if let Some(selected) = selected
        && let Err(error) = copy(shared, pasteboard, &selected)
    {
        log::error!("copy on select failed: {error:#}");
    }
}

/// Writes `selected` as plain text when `decide` says so and records it, as one own write the
/// watcher leaves alone: in the history marked `Origin::Selection` with "Copied", or, when it
/// looks like a password, concealed and out of the history.
fn copy(shared: &Shared, pasteboard: &dyn Pasteboard, selected: &SelectionRead) -> Result<()> {
    let store = shared.store()?;
    let text = PasteboardContent::Text(selected.text.clone());
    let kind = content::kind_for(&text, "");
    let keep_out_of_history = {
        // Held until the write is remembered, so the watcher cannot take it for a copy.
        let mut own = lock(&shared.own_write);
        let count = pasteboard.change_count();
        let ours = own.is_some_and(|own| own.count == count);
        let current = current(
            &pasteboard.read()?,
            kind.as_ref(),
            &lock(&shared.history),
            ours,
        );
        let selection = Selection {
            text: &selected.text,
            app: selected.app.as_ref(),
            editability: selected.editability,
        };
        let verdict = select_copy::decide(
            shared.select_switches(),
            &shared.select_rules(),
            &shared.app_rules(),
            &selection,
            shared.secret_settings().mode,
            current,
        );
        let Verdict::Copy {
            keep_out_of_history,
        } = verdict
        else {
            return Ok(());
        };
        // Another copy came in meanwhile: it is the user's, never overwritten.
        if pasteboard.change_count() != count {
            return Ok(());
        }
        pasteboard.write(&text, &RichText::default(), keep_out_of_history)?;
        *own = Some(OwnWrite {
            count: pasteboard.change_count(),
            recorded: true,
        });
        keep_out_of_history
    };
    if keep_out_of_history {
        if shared.secret_settings().signal {
            lock(&shared.notifier).notice(password_skipped_notice());
        }
        return Ok(());
    }
    let Some(kind) = kind else {
        return Ok(());
    };
    let entry = Entry {
        id: uuid::Uuid::new_v4().to_string(),
        kind: kind.clone(),
        created_at: unix_now(),
        pinned: false,
        source_app: selected.app.clone(),
        rich: None,
        secret: None,
        origin: None,
    };
    let repeat = {
        let mut history = lock(&shared.history);
        let repeat = history.is_latest(&kind);
        let orphans = history.add_selection(entry);
        store.delete_files(&orphans);
        save(shared, &store, &history)?;
        repeat
    };
    shared.notify();
    if !repeat {
        lock(&shared.notifier).notice(copied_notice(&kind));
    }
    Ok(())
}

/// The clipboard as `decide` sees it. `selection`: the selected text's kind (`None` when it is
/// not stored); `ours`: Toolcrab wrote what it holds, which is never lost.
fn current(
    read: &PasteboardRead,
    selection: Option<&EntryKind>,
    history: &History,
    ours: bool,
) -> Current {
    match read {
        PasteboardRead::Content { content, .. } => {
            let now = content::kind_for(content, "");
            Current {
                same_text: now
                    .as_ref()
                    .zip(selection)
                    .is_some_and(|(now, selection)| now.same_content(selection)),
                kept: ours || now.as_ref().is_some_and(|now| history.has(now)),
            }
        }
        PasteboardRead::Empty => Current {
            same_text: false,
            kept: true,
        },
        PasteboardRead::Concealed | PasteboardRead::Transient => Current {
            same_text: false,
            kept: ours,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::content::MAX_TEXT_CHARS;
    use crate::service::select_copy::{MIN_CHARS, SelectAppRule, SelectSwitches};
    use crate::service::{
        AppRule, COPIED_NOTICE, ClipboardService, Origin, PASSWORD_NOTICE, PasswordMode,
        SecretSettings, english,
    };
    use crate::test_dir;
    use crate::test_support::{FakePasteboard, excluded, text_from};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::{Duration, Instant};
    use toolcrab_core::notice::{Glance, Notice, Notifier};
    use toolcrab_core::testing::TempDir;
    use toolcrab_platform::{AppId, Editability, FakeSelection};

    const POLL: Duration = Duration::from_millis(5);
    /// Long enough for many watcher polls.
    const SETTLE: Duration = Duration::from_millis(60);
    const TOKEN: &str = "ghp_aBcDeFgHiJkLmNoPqRsTuVwXyZ0123456789";

    fn end_at(x: f64) -> SelectionEnd {
        SelectionEnd {
            at: Some((x, 20.0)),
        }
    }

    /// A `FakeSelection` whose reads can fail or wait at a gate.
    #[derive(Clone, Default)]
    struct Source {
        fake: FakeSelection,
        fail: Arc<AtomicBool>,
        gate: Arc<(Mutex<bool>, Condvar)>,
    }

    impl Source {
        fn hold(&self, held: bool) {
            *self.gate.0.lock().unwrap() = held;
            self.gate.1.notify_all();
        }
    }

    impl SelectionSource for Source {
        fn watch(
            &self,
            on_end: Box<dyn Fn(SelectionEnd) + Send>,
        ) -> Result<Box<dyn SelectionWatch>> {
            self.fake.watch(on_end)
        }

        fn read(&self, end: SelectionEnd) -> Result<Option<SelectionRead>> {
            let read = self.fake.read(end)?;
            let mut held = self.gate.0.lock().unwrap();
            while *held {
                held = self.gate.1.wait(held).unwrap();
            }
            drop(held);
            if self.fail.load(Ordering::SeqCst) {
                anyhow::bail!("not allowed");
            }
            Ok(read)
        }
    }

    /// A running service on a fake pasteboard with a copier on a fake selection.
    struct Rig {
        shared: Arc<Shared>,
        pasteboard: FakePasteboard,
        source: Source,
        copier: SelectionCopier,
        notices: Arc<Mutex<Vec<Notice>>>,
        changes: Arc<AtomicUsize>,
        _service: ClipboardService,
        _dir: TempDir,
    }

    const ON: SelectSwitches = SelectSwitches {
        on: true,
        read_only: true,
        fields_everywhere: false,
    };

    impl Rig {
        fn new(name: &str, switches: SelectSwitches) -> Self {
            let dir = test_dir(name);
            let pasteboard = FakePasteboard::new();
            let shared = Arc::new(Shared::default());
            shared.set_secret_settings(SecretSettings {
                mode: PasswordMode::Expire,
                ..SecretSettings::default()
            });
            shared.set_select_switches(switches);
            let notices: Arc<Mutex<Vec<Notice>>> = Arc::default();
            let notifier = Notifier::default();
            let sink = notices.clone();
            notifier.connect(Box::new(move |glance| {
                if let Glance::Notice(notice) = glance {
                    sink.lock().unwrap().push(notice);
                }
            }));
            shared.set_notifier(notifier);
            let changes = Arc::new(AtomicUsize::new(0));
            let counter = changes.clone();
            shared.set_on_change(Arc::new(move || {
                counter.fetch_add(1, Ordering::SeqCst);
            }));
            let service = ClipboardService::start(
                Box::new(pasteboard.clone()),
                dir.to_path_buf(),
                POLL,
                shared.clone(),
                excluded,
            );
            assert!(wait(|| changes.load(Ordering::SeqCst) > 0), "loaded");
            let source = Source::default();
            let mut copier = SelectionCopier::start(
                Box::new(source.clone()),
                Box::new(pasteboard.clone()),
                shared.clone(),
            );
            copier.set_watching(switches.on);
            Self {
                shared,
                pasteboard,
                source,
                copier,
                notices,
                changes,
                _service: service,
                _dir: dir,
            }
        }

        fn select(&self, text: &str, app: &str, editability: Editability) {
            self.source.fake.select(Some(SelectionRead {
                text: text.into(),
                app: Some(AppId::parse(app)),
                editability,
            }));
        }

        /// Ends a selection gesture; false without a live watch.
        fn end(&self) -> bool {
            self.source.fake.end(end_at(10.0))
        }

        /// Ends a gesture and waits until it was read and dealt with.
        fn end_and_settle(&self) {
            let reads = self.source.fake.reads().len();
            assert!(self.end(), "watching");
            assert!(wait(|| self.source.fake.reads().len() > reads), "read");
            std::thread::sleep(SETTLE);
        }

        fn writes(&self) -> Vec<(PasteboardContent, bool)> {
            self.pasteboard.writes()
        }

        fn notice_kinds(&self) -> Vec<&'static str> {
            self.notices
                .lock()
                .unwrap()
                .iter()
                .map(|notice| notice.kind)
                .collect()
        }
    }

    /// Waits up to 2 s for `done`.
    fn wait(done: impl Fn() -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(2);
        while !done() {
            if Instant::now() > deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        true
    }

    fn written(text: &str, concealed: bool) -> (PasteboardContent, bool) {
        (PasteboardContent::Text(text.into()), concealed)
    }

    #[test]
    fn off_by_default_nothing_is_watched_and_the_switch_starts_and_stops_the_watch() {
        let mut rig = Rig::new("select-off", SelectSwitches::default());
        rig.select("hello world", "com.apple.Safari", Editability::ReadOnly);
        assert!(!rig.end(), "no watch while off");
        std::thread::sleep(SETTLE);
        assert!(rig.source.fake.reads().is_empty());
        assert!(rig.writes().is_empty());
        rig.shared.set_select_switches(ON);
        rig.copier.set_watching(true);
        rig.end_and_settle();
        assert_eq!(rig.writes(), [written("hello world", false)]);
        rig.copier.set_watching(false);
        assert!(!rig.end(), "stopped");
        rig.copier.set_watching(true);
        assert!(rig.end(), "started again");
        drop(rig.copier);
        assert!(
            !rig.source.fake.end(end_at(1.0)),
            "dropping it stops the watch"
        );
    }

    #[test]
    fn a_read_only_selection_is_copied_and_recorded_once_with_one_copied_notice() {
        let rig = Rig::new("select-once", ON);
        rig.select("hello world", "com.apple.Safari", Editability::ReadOnly);
        let before = rig.changes.load(Ordering::SeqCst);
        rig.end_and_settle();
        assert_eq!(rig.writes(), [written("hello world", false)]);
        let entries = rig.shared.entries();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].origin, Some(Origin::Selection));
        assert_eq!(
            entries[0].source_app,
            Some(AppId::parse("com.apple.Safari"))
        );
        assert!(matches!(&entries[0].kind, EntryKind::Text { text } if text == "hello world"));
        assert_eq!(rig.notice_kinds(), [COPIED_NOTICE]);
        assert_eq!(
            english(&rig.notices.lock().unwrap()[0].text),
            "Copied",
            "the same notice as a copy"
        );
        assert_eq!(
            rig.changes.load(Ordering::SeqCst),
            before + 1,
            "the watcher did not record it again"
        );
        rig.pasteboard.copy_text("the user's own copy");
        assert!(wait(|| rig.shared.entries().len() == 2));
        let entries = rig.shared.entries();
        assert_eq!(entries[0].origin, None, "a copy right after is the user's");
        assert!(wait(|| rig.notice_kinds().len() == 2));
    }

    #[test]
    fn an_editable_selection_follows_the_fields_switch_and_the_app_list() {
        let preset = select_copy::rules_from_config(None, &toolcrab_ui::i18n::words())
            .into_keys()
            .next()
            .expect("this OS has preset terminals");
        let editor = AppId::parse("com.apple.TextEdit");
        let fields = SelectSwitches {
            fields_everywhere: true,
            ..ON
        };
        let off = [(editor.clone(), SelectAppRule::Off)];
        let cases: [(&str, SelectSwitches, &AppId, Editability, &[_], bool); 6] = [
            ("field", ON, &editor, Editability::Editable, &[], false),
            ("unknown", ON, &editor, Editability::Unknown, &[], false),
            (
                "fields on",
                fields,
                &editor,
                Editability::Editable,
                &[],
                true,
            ),
            ("preset", ON, &preset, Editability::Editable, &[], true),
            (
                "app off",
                fields,
                &editor,
                Editability::Editable,
                &off,
                false,
            ),
            (
                "read-only off",
                ON,
                &editor,
                Editability::ReadOnly,
                &off,
                false,
            ),
        ];
        for (index, (name, switches, app, editability, rules, copied)) in
            cases.into_iter().enumerate()
        {
            let rig = Rig::new(&format!("select-field-{index}"), switches);
            let mut select_rules =
                select_copy::rules_from_config(None, &toolcrab_ui::i18n::words());
            select_rules.extend(rules.iter().cloned());
            rig.shared.set_select_rules(select_rules);
            rig.select("some words", &app.to_string(), editability);
            rig.end_and_settle();
            assert_eq!(rig.writes().len(), usize::from(copied), "{name}");
            assert_eq!(rig.shared.entries().len(), usize::from(copied), "{name}");
        }
    }

    #[test]
    fn a_secret_looking_selection_is_written_concealed_and_never_kept() {
        let rig = Rig::new("select-secret", ON);
        rig.select(TOKEN, "com.apple.Safari", Editability::ReadOnly);
        rig.end_and_settle();
        assert_eq!(rig.writes(), [written(TOKEN, true)]);
        assert!(rig.shared.entries().is_empty());
        assert_eq!(rig.notice_kinds(), [PASSWORD_NOTICE]);
        rig.select("plain words", "com.apple.Safari", Editability::ReadOnly);
        rig.end_and_settle();
        assert_eq!(
            rig.writes().len(),
            2,
            "its own concealed write is no content to protect"
        );
        assert_eq!(rig.shared.entries().len(), 1);
    }

    #[test]
    fn the_same_text_or_what_the_history_did_not_keep_is_never_overwritten() {
        let never = "com.agilebits.onepassword7";
        let many = (0..=crate::service::content::MAX_FILES)
            .map(|n| format!("/tmp/{n}").into())
            .collect();
        let held: [(&str, PasteboardRead); 5] = [
            ("same text", text_from("  hello world\n", "com.apple.Notes")),
            ("concealed", PasteboardRead::Concealed),
            ("transient", PasteboardRead::Transient),
            ("never app", text_from("from a vault", never)),
            (
                "too many files",
                PasteboardRead::Content {
                    content: PasteboardContent::Files(many),
                    source_app: None,
                    rich: RichText::default(),
                },
            ),
        ];
        for (index, (name, read)) in held.into_iter().enumerate() {
            let rig = Rig::new(&format!("select-held-{index}"), ON);
            rig.shared
                .set_app_rules([(AppId::parse(never), AppRule::Never)].into());
            rig.pasteboard.copy(read.clone());
            assert!(rig.pasteboard.wait_read(), "{name}: seen by the watcher");
            std::thread::sleep(SETTLE);
            let entries = rig.shared.entries().len();
            rig.select("hello world", "com.apple.Safari", Editability::ReadOnly);
            rig.end_and_settle();
            assert!(rig.writes().is_empty(), "{name}");
            assert_eq!(rig.pasteboard.current(), read, "{name}");
            assert_eq!(rig.shared.entries().len(), entries, "{name}");
        }
    }

    #[test]
    fn nothing_selected_does_nothing() {
        let rig = Rig::new("select-none", ON);
        rig.source.fake.select(None);
        rig.end_and_settle();
        assert!(rig.writes().is_empty());
        assert!(rig.shared.entries().is_empty());
        assert!(rig.notice_kinds().is_empty());
        assert!(!rig.shared.selection_denied());
    }

    #[test]
    fn a_failed_read_raises_the_permission_need_once_and_a_good_read_clears_it() {
        let mut rig = Rig::new("select-denied", ON);
        rig.select("hello world", "com.apple.Safari", Editability::ReadOnly);
        rig.source.fail.store(true, Ordering::SeqCst);
        let before = rig.changes.load(Ordering::SeqCst);
        rig.end_and_settle();
        assert!(rig.shared.selection_denied());
        assert_eq!(rig.changes.load(Ordering::SeqCst), before + 1, "told once");
        rig.end_and_settle();
        assert!(rig.shared.selection_denied());
        assert_eq!(rig.changes.load(Ordering::SeqCst), before + 1, "not again");
        assert!(rig.writes().is_empty());
        rig.source.fail.store(false, Ordering::SeqCst);
        rig.end_and_settle();
        assert!(
            !rig.shared.selection_denied(),
            "a read that works clears it"
        );
        assert_eq!(rig.writes(), [written("hello world", false)]);
        rig.source.fail.store(true, Ordering::SeqCst);
        rig.end_and_settle();
        assert!(rig.shared.selection_denied());
        rig.copier.set_watching(false);
        assert!(!rig.shared.selection_denied(), "off: nothing is needed");
    }

    #[test]
    fn ends_during_a_read_lead_to_one_more_read_of_the_newest() {
        let rig = Rig::new("select-burst", ON);
        rig.select("hello world", "com.apple.Safari", Editability::ReadOnly);
        rig.source.hold(true);
        assert!(rig.source.fake.end(end_at(1.0)));
        assert!(wait(|| rig.source.fake.reads().len() == 1));
        for x in [2.0, 3.0, 4.0] {
            assert!(rig.source.fake.end(end_at(x)));
        }
        rig.source.hold(false);
        assert!(wait(|| rig.source.fake.reads().len() == 2));
        std::thread::sleep(SETTLE);
        assert_eq!(rig.source.fake.reads(), [end_at(1.0), end_at(4.0)]);
        assert_eq!(rig.writes(), [written("hello world", false)], "once");
    }

    #[test]
    fn lengths_at_the_edges_of_what_is_copied() {
        let rig = Rig::new("select-lengths", ON);
        let longest = "a".repeat(MAX_TEXT_CHARS);
        let cases = [
            ("a".repeat(MIN_CHARS - 1), false),
            (format!("  {}  ", "a".repeat(MIN_CHARS - 1)), false),
            ("b".repeat(MIN_CHARS), true),
            (longest.clone(), true),
            (format!("{longest}a"), false),
        ];
        let mut copies = 0;
        for (text, copied) in cases {
            rig.select(&text, "com.apple.Safari", Editability::ReadOnly);
            rig.end_and_settle();
            copies += usize::from(copied);
            wait(|| rig.writes().len() == copies);
            assert_eq!(rig.writes().len(), copies, "{} chars", text.len());
        }
        assert!(wait(|| rig.shared.entries().len() == 2));
    }
}
