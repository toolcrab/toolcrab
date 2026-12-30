//! The clipboard history service: a background thread that watches the pasteboard, records
//! new copies into the history and saves it. No UI.

pub mod apps;
mod content;
pub mod formatting;
mod history;
mod search;
pub mod select_copy;
mod select_worker;
mod store;

pub use apps::{AppRule, AppRules};
pub use history::{
    Entry, EntryKind, LIKELY_SECRET_LIFETIME_SECS, MAX_UNPINNED, Origin, RichFiles, SecretMark,
};
pub use search::{matches, matches_shown};
pub use select_copy::{SelectAppRule, SelectAppRules, SelectSwitches};
pub use select_worker::SelectionCopier;
pub use store::{images_dir, is_stored_image};

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use toolcrab_core::acting_agent;
use toolcrab_core::notice::{Glyph, Label, Notice, Notifier};
use toolcrab_core::selection::{Marks, OwnWrite};
use toolcrab_platform::{
    AppId, BackupExclusionError, Pasteboard, PasteboardContent, PasteboardRead, RichText,
};

use history::{History, Taken};
use store::{Loaded, Store};

/// Called after the history or a state readers see with it (a held password, an agent's hold, the
/// load damage, the selection permission) changed, but not when an undo ends, on the thread that
/// changed it (the service thread for new copies and the initial load, the caller's thread for its
/// own change).
pub type OnChange = Arc<dyn Fn() + Send + Sync>;

/// Called after one app's rule changed (`None`: the rule was removed), on the caller's thread.
pub type OnRuleChange = Arc<dyn Fn(&AppId, Option<AppRule>) + Send + Sync>;

/// Called after one app's copy-on-select rule changed (`None`: removed), on the caller's thread.
pub type OnSelectRuleChange = Arc<dyn Fn(&AppId, Option<SelectAppRule>) + Send + Sync>;

/// How long a likely password held back can be brought back before it is gone.
pub const PASSWORD_UNDO_WINDOW: Duration = Duration::from_secs(10);

/// An entry removed with a new rule for its app, or a likely password held back (by
/// [`PasswordMode::Skip`] or an [`AppRule::Passwords`] rule), kept with its files until the undo
/// ends.
struct Pending {
    taken: Taken,
    /// The entry's app; always there for [`Why::Rule`].
    app: Option<AppId>,
    why: Why,
    /// A held password's formatting: in memory only, written when it is kept or brought back.
    rich: RichText,
}

impl Pending {
    /// The entry to put back, with a held password's formatting now written to `store`.
    fn into_taken(self, store: &Store) -> Taken {
        let mut taken = self.taken;
        if !self.rich.is_empty() {
            taken.entry.rich = store_rich(store, &taken.entry.kind, &self.rich);
        }
        taken
    }
}

/// How long entries an agent deleted can be brought back before they and their files go.
pub const AGENT_UNDO_WINDOW: Duration = Duration::from_secs(5 * 60);

/// Entries an agent deleted, in the order they were taken, kept with their files.
struct AgentHold {
    agent: String,
    taken: Vec<Taken>,
    until: Instant,
}

/// What an agent's deletes hold now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentDelete {
    /// The agent's record key.
    pub agent: String,
    pub count: usize,
    /// When the entries go for good.
    pub until: Instant,
}

enum Why {
    /// The entry went with a new rule for its app; the UI ends the undo, and undoing also
    /// removes the rule.
    Rule,
    /// The service ends the undo at this instant; the rule stays. `skipped`: held by
    /// [`PasswordMode::Skip`] (the UI offers Keep), else by an [`AppRule::Passwords`] rule (Undo).
    Password { until: Instant, skipped: bool },
}

/// `[clipboard] passwords`: what happens to a text or link copy that looks like a password.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PasswordMode {
    /// Not saved: held for [`PASSWORD_UNDO_WINDOW`] so it can be kept, then gone.
    #[default]
    Skip,
    /// Saved and marked [`SecretMark::Likely`]; deleted [`LIKELY_SECRET_LIFETIME_SECS`] after its
    /// copy unless kept or pinned.
    Expire,
    /// Saved and marked [`SecretMark::Likely`], never deleted on its own.
    Mark,
    /// No detection: saved like any text.
    Off,
}

impl PasswordMode {
    pub const ALL: [Self; 4] = [Self::Skip, Self::Expire, Self::Mark, Self::Off];

    /// The mode for a config word; `None` for a word this version does not know.
    pub fn parse(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.as_config() == word)
    }

    pub fn as_config(self) -> &'static str {
        match self {
            Self::Skip => "skip",
            Self::Expire => "expire",
            Self::Mark => "mark",
            Self::Off => "off",
        }
    }

    /// Likely passwords are saved as marked entries (their cards exist).
    pub fn saves_marked(self) -> bool {
        matches!(self, Self::Expire | Self::Mark)
    }
}

/// `[clipboard] passwords` and `password_signal`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SecretSettings {
    pub mode: PasswordMode,
    /// Post the password notices on the closed island, and (with marked entries) show the
    /// attention indicator.
    pub signal: bool,
}

impl Default for SecretSettings {
    fn default() -> Self {
        Self {
            mode: PasswordMode::default(),
            signal: true,
        }
    }
}

impl SecretSettings {
    /// Whether marked likely passwords show in the attention indicator: in [`PasswordMode::Skip`]
    /// nothing is left to handle, in [`PasswordMode::Off`] nothing is marked.
    pub fn signals_attention(&self) -> bool {
        self.signal && self.mode.saves_marked()
    }
}

/// A saved history that did not load whole, for the user to be told; never its content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadDamage {
    /// How many entries were left out; `None`: the file could not be read at all, so the
    /// history started empty.
    pub dropped: Option<usize>,
    /// Where the unread entries are kept, or with `dropped` `None` the file as it was.
    pub kept: PathBuf,
}

/// A likely password held back now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldCopy {
    /// The held entry's id: a new hold gets a new one.
    pub id: String,
    /// The app it was copied in, when known.
    pub app: Option<AppId>,
    /// Held by [`PasswordMode::Skip`] (else by its app's [`AppRule::Passwords`] rule).
    pub skipped: bool,
}

/// The history as readers see it. One `Shared` lives as long as the feature; a running
/// service fills it, a stopping one empties it.
#[derive(Default)]
pub struct Shared {
    history: Mutex<History>,
    /// The history directory while a service runs.
    dir: Mutex<Option<PathBuf>>,
    /// False until the saved history has loaded (saving the empty one would overwrite it), and
    /// while what the load could not read is still in `history.json` alone (see [`save`]).
    save_enabled: AtomicBool,
    /// The saved history has loaded and the service has not stopped: copy on select writes
    /// and records only then. Cleared under `own_write`.
    live: AtomicBool,
    on_change: Mutex<Option<OnChange>>,
    /// Toolcrab's own last write and an app's pressed Copy still awaited (see
    /// [`Shared::own_write()`], [`toolcrab_core::selection::PressEngine`]): the app's press
    /// engine's marks once copy on select is wired.
    own_write: Marks,
    /// The last selection read failed for want of a permission (see
    /// [`Shared::selection_denied()`]).
    selection_denied: AtomicBool,
    notifier: Mutex<Notifier>,
    /// Per-app rules; they outlive a stopped service, as the config does.
    rules: Mutex<AppRules>,
    on_rule_change: Mutex<Option<OnRuleChange>>,
    /// Per-app copy-on-select rules, kept like `rules`.
    select_rules: Mutex<SelectAppRules>,
    select_switches: Mutex<SelectSwitches>,
    on_select_rule_change: Mutex<Option<OnSelectRuleChange>>,
    pending: Mutex<Option<Pending>>,
    /// Apart from `pending`, so neither undo ends the other.
    agent_hold: Mutex<Option<AgentHold>>,
    secret_settings: Mutex<SecretSettings>,
    load_damage: Mutex<Option<LoadDamage>>,
    /// How many [`store::SetAside::files`] were there at the last look.
    set_aside: AtomicUsize,
    /// What the index on disk names beside the live history (see [`save`]). Locked after `history`
    /// and before `pending` and `agent_hold`.
    superseded: Mutex<Superseded>,
    /// The watcher records no copy (see [`Shared::set_paused`]).
    paused: AtomicBool,
    /// The time `now` answers while a test holds it.
    #[cfg(test)]
    held_time: Mutex<Option<Instant>>,
}

/// What the index on disk still names after changes that are not saved.
#[derive(Default)]
struct Superseded {
    /// The last [`save`] did not reach the disk, so the index there is behind the live history.
    owed: bool,
    /// The entries that own files, as the index on disk has them: loaded or last saved.
    saved: Vec<Entry>,
    /// Files the live history replaced or evicted and `saved` still names.
    files: Vec<String>,
}

impl Superseded {
    /// Remembers `entries` as the ones the index on disk holds now.
    fn set_saved(&mut self, entries: &[Entry]) {
        self.owed = false;
        let with_files = entries
            .iter()
            .filter(|entry| entry.has_rich() || entry.kind.image_file().is_some());
        self.saved = with_files.cloned().collect();
    }

    /// Deletes `files` and those that waited, except the files `in_use`; one the index on disk
    /// still names waits for a save without it.
    fn release(&mut self, store: &Store, files: Vec<String>, in_use: &HashSet<String>) {
        self.files.extend(files);
        let named: HashSet<String> = self.saved.iter().flat_map(Entry::owned_files).collect();
        let (wait, mut go): (Vec<String>, Vec<String>) = std::mem::take(&mut self.files)
            .into_iter()
            .partition(|file| named.contains(file));
        self.files = wait;
        go.retain(|file| !in_use.contains(file));
        store.delete_files(&go);
    }
}

/// The kind of the "Copied" notice on the closed island.
pub const COPIED_NOTICE: &str = "clipboard.copied";

/// A very short hint of what was copied, never the content (the screen may be shared).
pub fn copied_hint(kind: &EntryKind) -> Label {
    match kind {
        EntryKind::Text { .. } => Label::key("clipboard.notice.text"),
        EntryKind::Link { .. } => Label::key("clipboard.notice.link"),
        EntryKind::Image { .. } => Label::key("clipboard.notice.image"),
        EntryKind::Files { paths } => Label::plural("clipboard.notice.files", paths.len() as u64),
    }
}

/// The English text of a notice's `label`, for tests.
#[cfg(test)]
pub(crate) fn english(label: &Label) -> String {
    match label {
        Label::Plain(text) => text.clone(),
        Label::Key {
            key,
            count: Some(count),
            ..
        } => toolcrab_ui::i18n::plural_in("en", key, *count, &[]),
        Label::Key { key, .. } => toolcrab_ui::i18n::text_in("en", key, &[]),
    }
}

pub fn copied_notice(kind: &EntryKind) -> Notice {
    Notice::new(
        COPIED_NOTICE,
        Glyph::Clipboard,
        Label::key("clipboard.notice.copied"),
    )
    .detail(copied_hint(kind))
    .island_switch(NOTIFY_SWITCH)
}

/// "Copied, not pasted" for a chosen entry whose paste the app in front refused because it runs as
/// administrator; the entry is on the clipboard, so the user can paste it by hand. `None` for any
/// other failure.
pub fn paste_failed_notice(error: &anyhow::Error) -> Option<Notice> {
    toolcrab_platform::is_paste_into_elevated(error).then(|| {
        Notice::new(
            COPIED_NOTICE,
            Glyph::Clipboard,
            Label::key("clipboard.notice.copied"),
        )
        .detail(Label::key("dictation.notice.not_pasted_elevated"))
    })
}

/// The `[island]` switch that gates "Copied".
pub const NOTIFY_SWITCH: &str = "notify_copy";

/// The kind of every password notice, so "deleted" replaces "Password?" in place.
pub const PASSWORD_NOTICE: &str = "clipboard.password";

pub const PASSWORD_NOTICE_DURATION: Duration = Duration::from_secs(4);

/// What the closed island shows instead of "Copied" for a new likely password; never its text.
pub fn password_notice() -> Notice {
    Notice {
        duration: PASSWORD_NOTICE_DURATION,
        ..Notice::new(
            PASSWORD_NOTICE,
            Glyph::Lock,
            Label::key("clipboard.notice.password_maybe"),
        )
    }
}

/// A likely password held back by an [`AppRule::Passwords`] rule.
pub fn password_deleted_notice() -> Notice {
    Notice {
        duration: PASSWORD_NOTICE_DURATION,
        ..Notice::new(
            PASSWORD_NOTICE,
            Glyph::Lock,
            Label::key("clipboard.notice.password"),
        )
        .detail(Label::key("clipboard.notice.deleted"))
    }
}

/// The kind of the notices about entries the user removed or brings back.
pub const HISTORY_NOTICE: &str = "clipboard.history";

fn history_notice(text: Label, detail: Label) -> Notice {
    Notice {
        duration: PASSWORD_NOTICE_DURATION,
        ..Notice::new(HISTORY_NOTICE, Glyph::Clipboard, text).detail(detail)
    }
}

/// Entries the user removed while [`Shared::saving_off`].
pub fn removed_until_restart_notice() -> Notice {
    history_notice(
        Label::key("clipboard.notice.removed"),
        Label::key("clipboard.notice.until_restart"),
    )
}

/// `left` damaged files the user's clear could not delete.
pub fn files_left_notice(left: usize) -> Notice {
    history_notice(
        Label::key("clipboard.notice.not_all_deleted"),
        Label::plural("clipboard.notice.files_left", left as u64),
    )
}

/// Entries an undo could not bring back, as the limit dropped them at once.
pub fn not_restored_notice() -> Notice {
    history_notice(
        Label::key("clipboard.notice.not_restored"),
        Label::key("clipboard.notice.history_full"),
    )
}

/// A likely password held back by [`PasswordMode::Skip`].
pub fn password_skipped_notice() -> Notice {
    Notice {
        duration: PASSWORD_NOTICE_DURATION,
        ..Notice::new(
            PASSWORD_NOTICE,
            Glyph::Lock,
            Label::key("clipboard.notice.password"),
        )
        .detail(Label::key("clipboard.notice.not_saved"))
    }
}

impl Shared {
    /// A copy of the current entries: pinned first, then newest first.
    pub fn entries(&self) -> Vec<Entry> {
        lock(&self.history).entries()
    }

    /// What the last start could not load of the saved history.
    pub fn load_damage(&self) -> Option<LoadDamage> {
        lock(&self.load_damage).clone()
    }

    /// Whether changes to the loaded history are not saved, so a restart brings back what the saved
    /// history holds; every change tries to end that (see [`save`]). False while no service runs or
    /// the history still loads.
    ///
    /// Decision record: `docs/adr/0052-clipboard-history-on-disk.md`.
    pub fn saving_off(&self) -> bool {
        self.live.load(Ordering::SeqCst) && !self.save_enabled.load(Ordering::SeqCst)
    }

    /// How many damaged history files the user's clear would delete too: those set aside, and
    /// `history.json` itself while [`Shared::saving_off`].
    pub fn damaged_files(&self) -> usize {
        self.set_aside.load(Ordering::SeqCst) + usize::from(self.saving_off())
    }

    fn count_set_aside(&self, store: &Store) {
        let count = store.set_aside().files.len();
        self.set_aside.store(count, Ordering::SeqCst);
    }

    /// Where the PNG of an image entry is stored, while the service runs (see
    /// [`Store::image_path`]).
    pub fn image_path(&self, file: &str) -> Option<PathBuf> {
        let dir = lock(&self.dir).clone()?;
        Store::new(dir).image_path(file)
    }

    /// Where a formatting file ([`RichFiles`] name) is stored, while the service runs.
    pub fn rich_path(&self, name: &str) -> Option<PathBuf> {
        let dir = lock(&self.dir).clone()?;
        Store::new(dir).rich_path(name)
    }

    /// Where the "Copied" and password notices go.
    pub fn set_notifier(&self, notifier: Notifier) {
        *lock(&self.notifier) = notifier;
    }

    /// Shows `notice` on the island, when one is connected.
    pub fn notice(&self, notice: Notice) {
        lock(&self.notifier).notice(notice);
    }

    /// Runs `write` (Toolcrab writing the pasteboard) and, when the change count moved across it,
    /// remembers the count after it, so the watcher records that copy without a "Copied" notice:
    /// also when `write` failed after it had changed the pasteboard. A `write` that failed before
    /// it changed anything ([`toolcrab_platform::is_pasteboard_untouched`]) marks nothing, as a
    /// failure before `own_write` does: the count moved for another app's copy, which keeps its
    /// rules. Then, when `write` succeeded, runs `then` (the steps after the write), whose result
    /// does not decide whose the change is. The watcher waits for the lock until `then` is done, so
    /// it cannot see the new count before it is remembered.
    pub fn own_write<R>(
        &self,
        pasteboard: &dyn Pasteboard,
        write: impl FnOnce() -> Result<()>,
        then: impl FnOnce() -> Result<R>,
    ) -> Result<R> {
        let mut own = lock(&self.own_write);
        let before = pasteboard.change_count();
        let written = write();
        let count = pasteboard.change_count();
        let untouched = written
            .as_ref()
            .is_err_and(toolcrab_platform::is_pasteboard_untouched);
        if count != before && !untouched {
            own.last = Some(OwnWrite {
                count,
                recorded: false,
            });
        }
        written?;
        then()
    }

    /// Whether Toolcrab made the pasteboard change `count`: `None` it did not, `Some(true)` it
    /// is in the history already (or kept out of it) and the watcher leaves it alone.
    fn own_write_at(&self, count: i64) -> Option<bool> {
        lock(&self.own_write).at(count).map(|own| own.recorded)
    }

    /// Makes the watcher read `marks`, the press engine's
    /// ([`toolcrab_core::selection::PressEngine::marks`]).
    pub(crate) fn set_marks(&mut self, marks: Marks) {
        self.own_write = marks;
    }

    /// The time an awaited press is told by: `Instant::now()`, or what a test set.
    fn now(&self) -> Instant {
        #[cfg(test)]
        if let Some(held) = *lock(&self.held_time) {
            return held;
        }
        Instant::now()
    }

    /// Makes `now` answer `at` until a later call (`None`: the real time again).
    #[cfg(test)]
    fn hold_time(&self, at: Option<Instant>) {
        *lock(&self.held_time) = at;
    }

    /// Whether a change seen `now` is left to the feature that awaits a pressed Copy.
    fn press_awaited(&self, now: Instant) -> bool {
        lock(&self.own_write).press_awaited(now)
    }

    /// The last selection read failed for want of a permission (macOS: Accessibility); false
    /// again after a read that works and while copy on select is off.
    pub fn selection_denied(&self) -> bool {
        self.selection_denied.load(Ordering::SeqCst)
    }

    /// Notifies the history listeners when it changes, so the permission warning follows.
    fn set_selection_denied(&self, denied: bool) {
        if self.selection_denied.swap(denied, Ordering::SeqCst) != denied {
            self.notify();
        }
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

    pub fn app_rules(&self) -> AppRules {
        lock(&self.rules).clone()
    }

    /// Replaces every rule (read from the config) without reporting a change.
    pub fn set_app_rules(&self, rules: AppRules) {
        *lock(&self.rules) = rules;
    }

    /// Sets or removes (`None`) the rule of one app; applies to the next copy. Reports the
    /// change when it is one.
    pub fn set_app_rule(&self, app: &AppId, rule: Option<AppRule>) {
        let before = {
            let mut rules = lock(&self.rules);
            match rule {
                Some(rule) => rules.insert(app.clone(), rule),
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

    /// `[selection] quick_action` (Copy), `read_only` and `fields`.
    pub fn set_select_switches(&self, switches: SelectSwitches) {
        *lock(&self.select_switches) = switches;
    }

    /// While `paused`, the pasteboard watcher records no copy, not even one made before it
    /// resumes; the history stays readable and its entries can be pasted.
    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::SeqCst);
    }

    pub fn select_switches(&self) -> SelectSwitches {
        *lock(&self.select_switches)
    }

    pub fn select_rules(&self) -> SelectAppRules {
        lock(&self.select_rules).clone()
    }

    /// Replaces every copy-on-select rule (read from the config) without reporting a change.
    pub fn set_select_rules(&self, rules: SelectAppRules) {
        *lock(&self.select_rules) = rules;
    }

    /// Sets or removes (`None`) one app's copy-on-select rule. Reports the change when it is
    /// one.
    pub fn set_select_rule(&self, app: &AppId, rule: Option<SelectAppRule>) {
        let before = {
            let mut rules = lock(&self.select_rules);
            match rule {
                Some(rule) => rules.insert(app.clone(), rule),
                None => rules.remove(app),
            }
        };
        if before == rule {
            return;
        }
        let on_change = lock(&self.on_select_rule_change).clone();
        if let Some(on_change) = on_change {
            on_change(app, rule);
        }
    }

    /// Sets the callback for copy-on-select rule changes, replacing an earlier one.
    pub fn set_on_select_rule_change(&self, on_change: OnSelectRuleChange) {
        *lock(&self.on_select_rule_change) = Some(on_change);
    }

    /// Fills the history with `entries`, kept in `dir`, as a started service does.
    #[cfg(test)]
    pub(crate) fn load(&self, dir: &std::path::Path, entries: Vec<Entry>) {
        *lock(&self.dir) = Some(dir.to_path_buf());
        *lock(&self.history) = History::from_entries(entries);
        self.save_enabled.store(true, Ordering::SeqCst);
    }

    fn store(&self) -> Result<Store> {
        match lock(&self.dir).clone() {
            Some(dir) => Ok(Store::new(dir)),
            None => anyhow::bail!("the clipboard is not running"),
        }
    }

    /// The files of the entries in `history` and of those held for an undo.
    fn files_in_use(&self, history: &History) -> HashSet<String> {
        let mut files: HashSet<String> = history
            .in_copy_order()
            .iter()
            .flat_map(Entry::owned_files)
            .collect();
        if let Some(pending) = lock(&self.pending).as_ref() {
            files.extend(pending.taken.entry.owned_files());
        }
        if let Some(hold) = lock(&self.agent_hold).as_ref() {
            files.extend(
                hold.taken
                    .iter()
                    .flat_map(|taken| taken.entry.owned_files()),
            );
        }
        files
    }

    /// Deletes every file of the entries `gone` from `history` for good, whether or not the change
    /// is saved: also the files the index on disk names for the same entry or the same content, and
    /// those it names for an entry `also` picks. A file in use stays.
    ///
    /// Decision record: `docs/adr/0052-clipboard-history-on-disk.md`.
    fn discard(
        &self,
        store: &Store,
        history: &History,
        gone: &[Entry],
        also: impl Fn(&Entry) -> bool,
    ) {
        let superseded = lock(&self.superseded);
        let in_use = self.files_in_use(history);
        let saved = superseded
            .saved
            .iter()
            .filter(|saved| also(saved) || gone.iter().any(|entry| entry.is_same(saved)));
        let mut files: Vec<String> = gone
            .iter()
            .chain(saved)
            .flat_map(Entry::owned_files)
            .collect();
        files.retain(|file| !in_use.contains(file));
        store.delete_files(&files);
    }

    /// Tries to turn saving on again after [`Shared::saving_off`]: puts aside what the load had to
    /// leave in `history.json`, which [`Shared::load_damage`] then names. The caller holds the
    /// history lock.
    fn try_saving_on(&self, store: &Store) {
        let mut damage = lock(&self.load_damage);
        let Some(left) = damage.as_mut() else {
            return;
        };
        match store.put_aside_again(left.dropped) {
            Ok(kept) => {
                log::info!("clipboard history: saving is on again");
                match kept {
                    Some(kept) => left.kept = kept,
                    None => *damage = None,
                }
                self.save_enabled.store(true, Ordering::SeqCst);
                self.count_set_aside(store);
            }
            Err(error) => log::warn!("clipboard history: saving stays off: {error:#}"),
        }
    }

    /// Whether a change is not on disk yet, so a restart undoes it.
    fn save_owed(&self) -> bool {
        lock(&self.superseded).owed
    }

    /// Saves `history` once more when [`Shared::save_owed`]. Whether that turned saving on, which
    /// the caller reports once it let go of the history lock.
    fn pay_save(&self, store: &Store, history: &History) -> bool {
        if !self.save_owed() {
            return false;
        }
        let off = self.saving_off();
        if let Err(error) = save(self, store, history, Vec::new()) {
            log::error!("clipboard history not saved: {error:#}");
        }
        off && !self.saving_off()
    }

    /// [`Shared::pay_save`] for a caller that changes nothing.
    fn retry_save(&self) {
        let Ok(store) = self.store() else {
            return;
        };
        let saving_on = self.pay_save(&store, &lock(&self.history));
        if saving_on {
            self.notify();
        }
    }

    /// Ends the undo of `taken`: their files are deleted. The index on disk may still hold them
    /// after a failed save, so that save is tried again.
    fn discard_taken(&self, taken: Vec<Taken>) {
        let Ok(store) = self.store() else {
            return;
        };
        let gone: Vec<Entry> = taken.into_iter().map(|taken| taken.entry).collect();
        let saving_on = {
            let history = lock(&self.history);
            let saving_on = self.pay_save(&store, &history);
            self.discard(&store, &history, &gone, |_| false);
            saving_on
        };
        if saving_on {
            self.notify();
        }
    }

    /// "Never save from this app": takes entry `id` out of the history (its files stay until
    /// [`Shared::finish_never_save`], so [`Shared::undo_never_save`] can bring it back exactly) and
    /// sets the app's rule to [`AppRule::Never`]. An earlier pending undo is finished first. The
    /// entry's app, or `None` (nothing changed) when there is no such entry or it has no source
    /// app. Nothing changes either when the history cannot be saved without the entry.
    pub fn never_save(&self, id: &str) -> Result<Option<AppId>> {
        self.take_with_rule(id, AppRule::Never)
    }

    /// "Always delete passwords from this app": like [`Shared::never_save`], with the rule
    /// [`AppRule::Passwords`].
    pub fn delete_passwords_from(&self, id: &str) -> Result<Option<AppId>> {
        self.take_with_rule(id, AppRule::Passwords)
    }

    fn take_with_rule(&self, id: &str, rule: AppRule) -> Result<Option<AppId>> {
        let store = self.store()?;
        let (app, before) = {
            let mut history = lock(&self.history);
            let Some(app) = history
                .in_copy_order()
                .iter()
                .find(|entry| entry.id == id)
                .and_then(|entry| entry.app().cloned())
            else {
                return Ok(None);
            };
            let Some(taken) = history.take(id) else {
                return Ok(None);
            };
            if let Err(error) = save(self, &store, &history, Vec::new()) {
                let _ = history.put_back(taken);
                return Err(error);
            }
            let before = lock(&self.pending).replace(Pending {
                taken,
                app: Some(app.clone()),
                why: Why::Rule,
                rich: RichText::default(),
            });
            (app, before)
        };
        self.finish(before);
        self.set_app_rule(&app, Some(rule));
        self.notify();
        Ok(Some(app))
    }

    /// Undoes the last [`Shared::never_save`], [`Shared::delete_passwords_from`] or held password:
    /// the entry returns to its place (unless the same content was copied again meanwhile; then
    /// only its files go), and the rule set with it is removed. True when the entry is in the history
    /// again. False: nothing to undo, the content was copied again, or the limit dropped the entry
    /// at once, which [`not_restored_notice`] tells the user.
    pub fn undo_never_save(&self) -> Result<bool> {
        let (app, rule, restored, dropped) = {
            let mut history = lock(&self.history);
            let Some(pending) = lock(&self.pending).take() else {
                return Ok(false);
            };
            let store = self.store()?;
            let (app, rule) = (pending.app.clone(), matches!(pending.why, Why::Rule));
            let taken = pending.into_taken(&store);
            let (id, kind) = (taken.entry.id.clone(), taken.entry.kind.clone());
            let superseded = history
                .put_back(taken)
                .unwrap_or_else(|entry| entry.owned_files());
            save(self, &store, &history, superseded)?;
            (app, rule, history.has_id(&id), !history.has(&kind))
        };
        if rule && let Some(app) = app {
            self.set_app_rule(&app, None);
        }
        self.notify();
        if dropped {
            self.notice(not_restored_notice());
        }
        Ok(restored)
    }

    /// The likely password held back now, while its undo lasts.
    pub fn held_password(&self) -> Option<HeldCopy> {
        let pending = lock(&self.pending);
        let pending = pending.as_ref()?;
        let Why::Password { skipped, .. } = pending.why else {
            return None;
        };
        Some(HeldCopy {
            id: pending.taken.entry.id.clone(),
            app: pending.taken.entry.app().cloned(),
            skipped,
        })
    }

    /// The app text of a held likely password (empty when it names none), while its undo
    /// lasts.
    pub fn held_password_app(&self) -> Option<String> {
        self.held_password()
            .map(|held| held.app.map(|app| app.to_string()).unwrap_or_default())
    }

    /// "Keep" on a held password: it is stored in its place by the time it was copied (below the
    /// copies made since), marked [`SecretMark::Kept`] (never flagged again), with its app and
    /// formatting; when the same content came back meanwhile, that entry is marked
    /// [`SecretMark::Kept`] instead. False when nothing is held, or when the limit dropped the
    /// entry at once, which [`password_skipped_notice`] tells the user.
    pub fn keep_held(&self) -> Result<bool> {
        let kept = {
            let mut history = lock(&self.history);
            let Some(pending) =
                lock(&self.pending).take_if(|pending| matches!(pending.why, Why::Password { .. }))
            else {
                return Ok(false);
            };
            let store = self.store()?;
            let mut taken = pending.into_taken(&store);
            let kind = taken.entry.kind.clone();
            taken.entry.secret = Some(SecretMark::Kept);
            let superseded = match history.put_back(taken) {
                Ok(orphans) => orphans,
                Err(entry) => {
                    history.keep_same(&entry.kind);
                    entry.owned_files()
                }
            };
            save(self, &store, &history, superseded)?;
            history.has(&kind)
        };
        self.notify();
        if !kept {
            self.notice(password_skipped_notice());
        }
        Ok(kept)
    }

    /// Ends the undo of a held password once its window is over at `now`.
    fn finish_expired_hold(&self, now: Instant) {
        let expired = lock(&self.pending).as_ref().is_some_and(
            |pending| matches!(pending.why, Why::Password { until, .. } if now >= until),
        );
        if expired {
            self.finish_never_save();
        }
    }

    /// Replaces the password settings (read from the config); applies to the next copy and
    /// the next sweep.
    pub fn set_secret_settings(&self, settings: SecretSettings) {
        *lock(&self.secret_settings) = settings;
    }

    pub fn secret_settings(&self) -> SecretSettings {
        *lock(&self.secret_settings)
    }

    /// "Keep" on a likely password: entry `id` is marked [`SecretMark::Kept`] and never flagged
    /// again. False when there is no such entry.
    pub fn keep_secret(&self, id: &str) -> Result<bool> {
        let store = self.store()?;
        {
            let mut history = lock(&self.history);
            if history.keep_secret(id).is_none() {
                return Ok(false);
            }
            save(self, &store, &history, Vec::new())?;
        }
        self.notify();
        Ok(true)
    }

    /// Deletes the entries whose [`SecretMark::Likely`] mark outlived
    /// [`LIKELY_SECRET_LIFETIME_SECS`] at `now` (Unix seconds), in [`PasswordMode::Expire`], also
    /// from an agent's hold. Reports a change only when one went.
    fn sweep_secrets(&self, now: u64) -> Result<()> {
        if self.secret_settings().mode != PasswordMode::Expire {
            return Ok(());
        }
        let store = self.store()?;
        let (went, saved) = {
            let mut history = lock(&self.history);
            let mut gone = Vec::new();
            {
                let mut slot = lock(&self.agent_hold);
                if let Some(hold) = slot.as_mut() {
                    hold.taken.retain(|taken| {
                        let expired = taken.entry.is_expired_secret(now);
                        if expired {
                            gone.push(taken.entry.clone());
                        }
                        !expired
                    });
                }
                slot.take_if(|hold| hold.taken.is_empty());
            }
            let listed = match history.has_likely_secret() {
                true => history.remove_expired_secrets(now),
                false => Vec::new(),
            };
            let unsaved = !listed.is_empty() || (!gone.is_empty() && self.save_owed());
            let saved = match unsaved {
                true => save(self, &store, &history, Vec::new()),
                false => Ok(()),
            };
            gone.extend(listed);
            if !gone.is_empty() {
                self.discard(&store, &history, &gone, |_| false);
            }
            (!gone.is_empty(), saved)
        };
        if went {
            self.notify();
        }
        saved
    }

    /// Ends the undo of the last [`Shared::never_save`] or held password: its entry's files are
    /// deleted.
    pub fn finish_never_save(&self) {
        let pending = lock(&self.pending).take();
        self.finish(pending);
    }

    /// Makes `pending` the undo; the one it replaces is finished.
    fn hold(&self, pending: Pending) {
        let before = lock(&self.pending).replace(pending);
        self.finish(before);
    }

    fn finish(&self, pending: Option<Pending>) {
        if let Some(Pending { taken, .. }) = pending {
            self.discard_taken(vec![taken]);
        }
    }

    /// The entries an agent's deletes hold now; never their content.
    pub fn agent_delete(&self) -> Option<AgentDelete> {
        lock(&self.agent_hold).as_ref().map(|hold| AgentDelete {
            agent: hold.agent.clone(),
            count: hold.taken.len(),
            until: hold.until,
        })
    }

    /// Brings every held entry back to its place with its pin, time and files; one whose
    /// content was copied again meanwhile is not (its files go), and the limit then applies as
    /// after any change; [`not_restored_notice`] tells the user when it dropped a held one. How many
    /// held entries are in the history again.
    pub fn undo_agent_delete(&self) -> Result<usize> {
        let store = self.store()?;
        let (restored, dropped) = {
            let mut history = lock(&self.history);
            let Some(hold) = lock(&self.agent_hold).take() else {
                return Ok(0);
            };
            let held: Vec<(String, EntryKind)> = hold
                .taken
                .iter()
                .map(|taken| (taken.entry.id.clone(), taken.entry.kind.clone()))
                .collect();
            let superseded = history.put_back_all(hold.taken);
            save(self, &store, &history, superseded)?;
            (
                held.iter().filter(|(id, _)| history.has_id(id)).count(),
                held.iter().any(|(_, kind)| !history.has(kind)),
            )
        };
        self.notify();
        if dropped {
            self.notice(not_restored_notice());
        }
        Ok(restored)
    }

    /// Ends the agent's hold now: its entries' files are deleted.
    pub fn end_agent_delete(&self) {
        let hold = lock(&self.agent_hold).take();
        self.end_agent_hold(hold);
    }

    /// Holds `taken` for `agent` until [`AGENT_UNDO_WINDOW`] after `now`. One hold at a time: the
    /// same agent's hold grows and its window restarts; another agent's is returned, for the caller
    /// to end.
    fn hold_for_agent(&self, agent: String, taken: Vec<Taken>, now: Instant) -> Option<AgentHold> {
        let until = now + AGENT_UNDO_WINDOW;
        let mut slot = lock(&self.agent_hold);
        match slot.as_mut() {
            Some(hold) if hold.agent == agent => {
                hold.taken.extend(taken);
                hold.until = until;
                None
            }
            _ => slot.replace(AgentHold {
                agent,
                taken,
                until,
            }),
        }
    }

    fn end_expired_agent_hold(&self, now: Instant) {
        let expired = lock(&self.agent_hold).take_if(|hold| now >= hold.until);
        self.end_agent_hold(expired);
    }

    fn end_agent_hold(&self, hold: Option<AgentHold>) {
        if let Some(hold) = hold {
            self.discard_taken(hold.taken);
        }
    }
}

/// What a [`ClipboardService::clear`] deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cleared {
    /// Entries of the history.
    pub removed: usize,
    /// Damaged history files that loads had set aside.
    pub damaged_files: usize,
}

/// Runs while it exists; dropping it stops the thread, waits for it and empties [`Shared`].
///
/// Decision record: `docs/adr/0055-clipboard-watching-and-own-writes.md`.
pub struct ClipboardService {
    shared: Arc<Shared>,
    store: Store,
    stop: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl ClipboardService {
    /// Starts watching `pasteboard`, keeping the history in `dir` and publishing it in `shared`.
    /// Checks for a new copy every `poll_interval`. What is on the pasteboard right now is not
    /// recorded. The saved history is loaded on the service thread, so
    /// [`ClipboardService::entries`] can be empty briefly; nothing is saved until it has loaded.
    /// Before loading, `dir` is made if missing and handed to `exclude_from_backup`
    /// ([`toolcrab_platform::exclude_from_backup`] in the app); a failure is logged and the service
    /// runs anyway.
    pub fn start(
        pasteboard: Box<dyn Pasteboard>,
        dir: PathBuf,
        poll_interval: Duration,
        shared: Arc<Shared>,
        exclude_from_backup: impl FnOnce(&Path) -> Result<(), BackupExclusionError> + Send + 'static,
    ) -> Self {
        let (stop, stopped) = mpsc::channel();
        let start_count = pasteboard.change_count();
        let store = Store::new(dir.clone());
        *lock(&shared.dir) = Some(dir.clone());
        shared.save_enabled.store(false, Ordering::SeqCst);
        shared.live.store(false, Ordering::SeqCst);
        *lock(&shared.load_damage) = None;
        shared.set_aside.store(0, Ordering::SeqCst);
        let worker = Worker {
            pasteboard,
            store: store.clone(),
            shared: shared.clone(),
        };
        let thread = thread::spawn(move || {
            toolcrab_platform::keep_out_of_backups_with(&dir, exclude_from_backup);
            worker.run(start_count, poll_interval, stopped)
        });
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

    /// See [`Shared::saving_off`].
    pub fn saving_off(&self) -> bool {
        self.shared.saving_off()
    }

    /// How many damaged history files are there now and may hold a deleted text: everything set
    /// aside, also what a clear never deletes ([`store::SetAside::others`]), and `history.json`
    /// itself while [`Shared::saving_off`].
    pub fn damaged_files_left(&self) -> usize {
        let aside = self.store.set_aside();
        aside.files.len() + aside.others + usize::from(self.saving_off())
    }

    /// Shows `notice` on the island, when one is connected.
    pub fn notice(&self, notice: Notice) {
        self.shared.notice(notice);
    }

    /// Where the PNG of an image entry ([`EntryKind::Image::file`]) is stored; `None` for a name
    /// that is not a stored image (see [`Store::image_path`]).
    pub fn image_path(&self, file: &str) -> Option<PathBuf> {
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
                .map_err(|error| log::warn!("cannot read {}: {error}", path.display()))
                .ok()
        };
        RichText {
            rtf: read(&rich.rtf),
            html: read(&rich.html),
        }
    }

    pub fn app_rules(&self) -> AppRules {
        self.shared.app_rules()
    }

    /// Sets or removes one app's rule (see [`Shared::set_app_rule`]).
    pub fn set_app_rule(&self, app: &AppId, rule: Option<AppRule>) {
        self.shared.set_app_rule(app, rule);
    }

    /// Sets or removes one app's copy-on-select rule (see [`Shared::set_select_rule`]).
    pub fn set_select_rule(&self, app: &AppId, rule: Option<SelectAppRule>) {
        self.shared.set_select_rule(app, rule);
    }

    /// Pins or unpins an entry and saves. False when there is no entry with `id`.
    pub fn set_pinned(&self, id: &str, pinned: bool) -> Result<bool> {
        let changed =
            self.change(|history| history.set_pinned(id, pinned).map(|orphans| ((), orphans)))?;
        Ok(changed.is_some())
    }

    /// Deletes an entry and saves; its files go even when the save fails or saving is off. False
    /// when there is no entry with `id`. Inside [`toolcrab_core::as_agent`], held instead.
    ///
    /// Decision record: `docs/adr/0052-clipboard-history-on-disk.md`.
    pub fn delete(&self, id: &str) -> Result<bool> {
        if let Some(agent) = acting_agent() {
            return Ok(
                self.hold_taken(agent, |history| history.take(id).into_iter().collect())? > 0,
            );
        }
        let saved = {
            let mut history = lock(&self.shared.history);
            let Some(taken) = history.take(id) else {
                return Ok(false);
            };
            let saved = save(&self.shared, &self.store, &history, Vec::new());
            self.shared
                .discard(&self.store, &history, &[taken.entry], |_| false);
            saved
        };
        self.shared.notify();
        saved?;
        Ok(true)
    }

    /// Removes unpinned entries, or all when `all`, and saves; the damaged files that loads set
    /// aside ([`store::SetAside::files`]) go too, with the images and formatting they name and their
    /// notice, unless the history could not be saved. The files of the removed entries go even
    /// then. Inside [`toolcrab_core::as_agent`], held instead, and what is set aside stays.
    ///
    /// Decision record: `docs/adr/0052-clipboard-history-on-disk.md`.
    pub fn clear(&self, all: bool) -> Result<Cleared> {
        if let Some(agent) = acting_agent() {
            let removed = self.hold_taken(agent, |history| history.take_cleared(all))?;
            return Ok(Cleared {
                removed,
                damaged_files: 0,
            });
        }
        let (removed, damaged_files, saved) = {
            let mut history = lock(&self.shared.history);
            let gone: Vec<Entry> = history
                .take_cleared(all)
                .into_iter()
                .map(|taken| taken.entry)
                .collect();
            let unsaved = !gone.is_empty()
                || !self.store.set_aside().files.is_empty()
                || self.shared.saving_off()
                || self.shared.save_owed();
            let saved = if unsaved {
                save(&self.shared, &self.store, &history, Vec::new())
            } else {
                Ok(())
            };
            self.shared.discard(&self.store, &history, &gone, |saved| {
                !history.has_id(&saved.id) && !history.has(&saved.kind)
            });
            let damaged_files = if saved.is_ok() && self.shared.save_enabled.load(Ordering::SeqCst)
            {
                self.store
                    .delete_set_aside(&self.shared.files_in_use(&history))
            } else {
                0
            };
            self.shared.count_set_aside(&self.store);
            (gone.len(), damaged_files, saved)
        };
        if removed + damaged_files > 0 {
            self.shared.notify();
        }
        saved?;
        let gone = lock(&self.shared.load_damage).take_if(|damage| !damage.kept.exists());
        if gone.is_some() {
            self.shared.notify();
        }
        Ok(Cleared {
            removed,
            damaged_files,
        })
    }

    /// Takes entries out with `take`, saves and holds them for `agent`. How many were taken.
    fn hold_taken(
        &self,
        agent: String,
        take: impl FnOnce(&mut History) -> Vec<Taken>,
    ) -> Result<usize> {
        let (count, ended, saved) = {
            let mut history = lock(&self.shared.history);
            let taken = take(&mut history);
            if taken.is_empty() {
                return Ok(0);
            }
            let count = taken.len();
            let ended = self.shared.hold_for_agent(agent, taken, Instant::now());
            let saved = save(&self.shared, &self.store, &history, Vec::new());
            (count, ended, saved)
        };
        self.shared.end_agent_hold(ended);
        self.shared.notify();
        saved?;
        Ok(count)
    }

    /// [`Shared::own_write()`] on this service's history.
    pub fn own_write<R>(
        &self,
        pasteboard: &dyn Pasteboard,
        write: impl FnOnce() -> Result<()>,
        then: impl FnOnce() -> Result<R>,
    ) -> Result<R> {
        self.shared.own_write(pasteboard, write, then)
    }

    /// Records Toolcrab's own write of `entry` marked concealed, which the watcher cannot read
    /// back: it moves up like any own write ([`History::add_own`]).
    pub fn wrote_concealed(&self, entry: &Entry) -> Result<()> {
        let own = Entry {
            created_at: unix_now(),
            source_app: None,
            rich: None,
            ..entry.clone()
        };
        self.change(|history| Some(((), history.add_own(own))))?;
        Ok(())
    }

    /// Applies `apply`; when it changed something (`Some((result, orphans))`), saves, then deletes
    /// the orphan files (see [`save`]), and notifies.
    fn change<R>(
        &self,
        apply: impl FnOnce(&mut History) -> Option<(R, Vec<String>)>,
    ) -> Result<Option<R>> {
        let result = {
            let mut history = lock(&self.shared.history);
            let Some((result, orphans)) = apply(&mut history) else {
                return Ok(None);
            };
            save(&self.shared, &self.store, &history, orphans)?;
            result
        };
        self.shared.notify();
        Ok(Some(result))
    }
}

impl Drop for ClipboardService {
    /// Decision record: `docs/adr/0052-clipboard-history-on-disk.md`.
    /// Decision record: `docs/adr/0055-clipboard-watching-and-own-writes.md`.
    fn drop(&mut self) {
        {
            let _own = lock(&self.shared.own_write);
            self.shared.live.store(false, Ordering::SeqCst);
        }
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        self.shared.finish_never_save();
        self.shared.end_agent_delete();
        self.shared.retry_save();
        {
            let mut history = lock(&self.shared.history);
            let live = std::mem::take(&mut *history);
            let mut superseded = std::mem::take(&mut *lock(&self.shared.superseded));
            let files = live.in_copy_order().iter().flat_map(Entry::owned_files);
            superseded.release(&self.store, files.collect(), &HashSet::new());
        }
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

/// Saves while the caller holds the history lock, so two writers never interleave their writes
/// (both use the same temp file). Then deletes `superseded` (files the change replaced or evicted,
/// not those of an entry the user or an agent removed: see [`Shared::discard`]) and those kept from
/// earlier unsaved changes. While saving is off, it first tries again to put aside what the load
/// could not read; when that works, saving is on from here. When the save fails, or writes nothing
/// because saving stays off ([`Shared::save_enabled`], no error), the files the index on disk names
/// stay until a save without them, and the save is owed ([`Shared::save_owed`]).
///
/// Decision record: `docs/adr/0052-clipboard-history-on-disk.md`.
fn save(shared: &Shared, store: &Store, history: &History, superseded: Vec<String>) -> Result<()> {
    let mut kept = lock(&shared.superseded);
    if !shared.save_enabled.load(Ordering::SeqCst) {
        shared.try_saving_on(store);
    }
    kept.owed = true;
    let saved = if shared.save_enabled.load(Ordering::SeqCst) {
        store
            .save(history.in_copy_order())
            .map(|()| kept.set_saved(history.in_copy_order()))
    } else {
        Ok(())
    };
    kept.release(store, superseded, &shared.files_in_use(history));
    saved
}

/// How often the service thread tries an owed save again ([`Shared::save_owed`]).
const SAVE_RETRY: Duration = Duration::from_secs(60);

/// Everything the service thread owns.
struct Worker {
    pasteboard: Box<dyn Pasteboard>,
    store: Store,
    shared: Arc<Shared>,
}

impl Worker {
    /// Decision record: `docs/adr/0052-clipboard-history-on-disk.md`.
    /// Decision record: `docs/adr/0055-clipboard-watching-and-own-writes.md`.
    fn run(self, start_count: i64, poll_interval: Duration, stopped: mpsc::Receiver<()>) {
        let loaded = self.store.load();
        {
            let mut history = lock(&self.shared.history);
            let damage = match loaded {
                Ok(Loaded {
                    entries,
                    dropped,
                    kept,
                }) => {
                    log::info!("clipboard history opened: {} entries", entries.len());
                    lock(&self.shared.superseded).set_saved(&entries);
                    *history = History::from_entries(entries);
                    kept.map(|kept| {
                        log::warn!(
                            "clipboard history: {dropped} entries could not be read, the file \
                             is kept at {}",
                            kept.display()
                        );
                        LoadDamage {
                            dropped: Some(dropped),
                            kept,
                        }
                    })
                }
                Err(error) => {
                    log::warn!("clipboard history starts empty: {error:#}");
                    let kept = error
                        .downcast_ref::<toolcrab_core::MovedAside>()
                        .map_or_else(|| self.store.history_path(), |moved| moved.0.clone());
                    Some(LoadDamage {
                        dropped: None,
                        kept,
                    })
                }
            };
            let can_save = damage.as_ref().is_none_or(|damage| {
                damage.kept != self.store.history_path() || !self.store.has_history_file()
            });
            self.shared.save_enabled.store(can_save, Ordering::SeqCst);
            if damage
                .as_ref()
                .is_some_and(|damage| damage.dropped.is_some())
                && let Err(error) = save(&self.shared, &self.store, &history, Vec::new())
            {
                log::error!("clipboard history not saved: {error:#}");
            }
            self.shared.count_set_aside(&self.store);
            *lock(&self.shared.load_damage) = damage;
            self.shared.live.store(true, Ordering::SeqCst);
        }
        self.shared.notify();
        self.sweep();

        let mut last_count = start_count;
        let mut last_front = self.pasteboard.frontmost_app();
        let mut next_retry = self.shared.now() + SAVE_RETRY;
        let mut busy = BusyRetries::default();
        loop {
            match stopped.recv_timeout(poll_interval) {
                Err(RecvTimeoutError::Timeout) => {}
                Ok(()) | Err(RecvTimeoutError::Disconnected) => return,
            }
            self.sweep();
            let now = self.shared.now();
            if now >= next_retry {
                next_retry = now + SAVE_RETRY;
                self.shared.retry_save();
            }
            let front = self.pasteboard.frontmost_app();
            let previous_front = std::mem::replace(&mut last_front, front.clone());
            let count = self.pasteboard.change_count();
            if count == last_count {
                continue;
            }
            if self.shared.press_awaited(self.shared.now()) {
                continue;
            }
            let unread_count = std::mem::replace(&mut last_count, count);
            if self.shared.paused.load(Ordering::SeqCst) {
                continue;
            }
            let own = match self.shared.own_write_at(count) {
                Some(true) => continue,
                own => own.is_some(),
            };
            match self.record(own, count, [front, previous_front]) {
                Ok(Some((kind, new_secret, repeat))) => {
                    self.shared.notify();
                    let signal = self.shared.secret_settings().signal;
                    if new_secret && signal {
                        lock(&self.shared.notifier).notice(password_notice());
                    } else if !own && !repeat {
                        lock(&self.shared.notifier).notice(copied_notice(&kind));
                    }
                }
                Ok(None) => {}
                Err(error)
                    if toolcrab_platform::is_pasteboard_busy(&error) && busy.retry(count) =>
                {
                    log::debug!("clipboard copy read again at the next poll: {error:#}");
                    last_count = unread_count;
                }
                Err(error) => log::error!("clipboard copy not recorded: {error:#}"),
            }
        }
    }

    /// The poll's housekeeping: expired likely passwords, an expired held password and an
    /// expired agent hold go.
    fn sweep(&self) {
        if let Err(error) = self.shared.sweep_secrets(unix_now()) {
            log::error!("expired clipboard passwords not deleted: {error:#}");
        }
        let now = Instant::now();
        self.shared.finish_expired_hold(now);
        self.shared.end_expired_agent_hold(now);
    }

    /// Reads the pasteboard and stores the copy if it passes the limits; a text or link that looks
    /// like a password is marked, or held back (by [`PasswordMode::Skip`] or an
    /// [`AppRule::Passwords`] rule). The kind of the stored copy when the history changed, and
    /// whether it is a new likely password (not a copy again of one already marked, nor Toolcrab's
    /// own write), and whether it is the newest entry's content again (see [`History::is_latest`]).
    /// `own`: Toolcrab wrote it (choosing an entry), so an existing entry keeps its formatting.
    /// `count` is the change count `own` was decided for: when the pasteboard changed again
    /// meanwhile, the content read belongs to that newer copy, which the next poll records, so
    /// nothing is recorded. `fronts`: the app in front at this poll and at the one before. A copy
    /// that names its app is that app's alone; otherwise the strictest rule of both apps applies
    /// and the entry is named after the first.
    ///
    /// Decision record: `docs/adr/0052-clipboard-history-on-disk.md`.
    /// Decision record: `docs/adr/0055-clipboard-watching-and-own-writes.md`.
    fn record(
        &self,
        own: bool,
        count: i64,
        fronts: [Option<AppId>; 2],
    ) -> Result<Option<(EntryKind, bool, bool)>> {
        let read = self.pasteboard.read()?;
        if self.pasteboard.change_count() != count {
            return Ok(None);
        }
        let PasteboardRead::Content {
            content,
            source_app,
            rich,
        } = read
        else {
            return Ok(None);
        };
        let id = uuid::Uuid::new_v4().to_string();
        let Some(kind) = content::kind_for(&content, &id) else {
            return Ok(None);
        };
        let [front, previous_front] = fronts;
        let (source_app, other_app) = match source_app {
            Some(declared) => (Some(declared), None),
            None => (front, previous_front),
        };
        let (source_app, other_app) = if own {
            (None, None)
        } else {
            (source_app, other_app)
        };
        let named = [source_app.as_ref(), other_app.as_ref()];
        let rule = if own {
            None
        } else {
            apps::rule_for_copy(&lock(&self.shared.rules), &named, sources_known())
        };
        if rule == Some(AppRule::Never) {
            if apps::app_unknown(&named, sources_known()) {
                log_unknown_app_not_saved();
            }
            return Ok(None);
        }
        let source_app = source_app.filter(|_| kind.is_text());
        if let (Some(file), PasteboardContent::Image(png)) = (kind.image_file(), &content) {
            self.store.write_image(file, png)?;
        }
        let settings = self.shared.secret_settings();
        let likely = settings.mode != PasswordMode::Off && is_likely_secret(&kind);
        let skipped = likely && settings.mode == PasswordMode::Skip;
        let holds = skipped || (likely && rule == Some(AppRule::Passwords));
        let mut entry = Entry {
            id,
            kind: kind.clone(),
            created_at: unix_now(),
            pinned: false,
            source_app,
            rich: None,
            secret: likely.then_some(SecretMark::Likely),
            origin: None,
        };
        let mut history = lock(&self.shared.history);
        if holds && !history.is_kept(&kind) {
            if !own && let Some(earlier) = history.remove_unmarked_same(&kind) {
                match save(&self.shared, &self.store, &history, Vec::new()) {
                    Ok(()) => log::info!("clipboard: an earlier copy of a held password removed"),
                    Err(error) => log::error!("clipboard history not saved: {error:#}"),
                }
                self.shared
                    .discard(&self.store, &history, &[earlier], |_| false);
            }
            let app = entry.source_app.clone();
            let taken = history.taken_new(entry);
            drop(history);
            let what = if skipped { "skipped" } else { "held back" };
            log::info!("clipboard: a likely password {what}");
            self.shared.hold(Pending {
                taken,
                app,
                why: Why::Password {
                    until: Instant::now() + PASSWORD_UNDO_WINDOW,
                    skipped,
                },
                rich: if own { RichText::default() } else { rich },
            });
            self.shared.notify();
            if settings.signal {
                let notice = if skipped {
                    password_skipped_notice()
                } else {
                    password_deleted_notice()
                };
                lock(&self.shared.notifier).notice(notice);
            }
            return Ok(None);
        }
        if !own {
            entry.rich = store_rich(&self.store, &kind, &rich);
        }
        let new_secret = likely && !own && history.mark_of(&kind).is_none();
        let repeat = history.is_latest(&kind);
        let orphans = if own {
            history.add_own(entry)
        } else {
            history.add(entry)
        };
        save(&self.shared, &self.store, &history, orphans)?;
        Ok(Some((kind, new_secret, repeat)))
    }
}

/// Writes the formatting of a text or link copy to `rich/`; a flavour that cannot be
/// written is dropped (the entry stays plain rather than being lost).
fn store_rich(store: &Store, kind: &EntryKind, rich: &RichText) -> Option<RichFiles> {
    if !matches!(kind, EntryKind::Text { .. } | EntryKind::Link { .. }) || rich.is_empty() {
        return None;
    }
    let stem = uuid::Uuid::new_v4().to_string();
    let write = |bytes: &Option<Vec<u8>>, extension: &str| {
        let bytes = bytes.as_ref()?;
        let name = format!("{stem}.{extension}");
        match store.write_rich(&name, bytes) {
            Ok(()) => Some(name),
            Err(error) => {
                log::warn!("clipboard formatting not kept: {error:#}");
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

/// Whether a text or link copy looks like a password, token or key.
fn is_likely_secret(kind: &EntryKind) -> bool {
    match kind {
        EntryKind::Text { text } | EntryKind::Link { url: text } => looks_secret(text),
        _ => false,
    }
}

fn looks_secret(text: &str) -> bool {
    toolcrab_secret::classify(text) != toolcrab_secret::Verdict::No
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_secs())
}

/// How many polls in a row read a copy again while another app holds the clipboard.
const BUSY_RETRIES: u32 = 5;

/// The busy reads of the latest copy that met one.
#[derive(Default)]
struct BusyRetries {
    count: Option<i64>,
    tries: u32,
}

impl BusyRetries {
    /// Whether the copy at change count `count`, just found busy, is read again at the next poll.
    fn retry(&mut self, count: i64) -> bool {
        if self.count != Some(count) {
            *self = Self {
                count: Some(count),
                tries: 0,
            };
        }
        self.tries += 1;
        self.tries <= BUSY_RETRIES
    }
}

/// Notes that a copy was not saved because its app is unknown and the list has a Never rule:
/// once a run as info, then as debug.
fn log_unknown_app_not_saved() {
    static LOGGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let note = "clipboard: a copy from an app the system does not name not saved: \
                the strictest app rule (Never save) applies to such copies";
    if LOGGED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        log::debug!("{note}");
    } else {
        log::info!("{note}");
    }
}

/// Whether this OS tells which app made a copy; its own tests run on any OS, with fakes.
fn sources_known() -> bool {
    cfg!(test) || source_known_with(toolcrab_platform::capabilities().source_app)
}

/// Only a source app the OS fully reports picks out an app; a limited one fails closed.
fn source_known_with(support: toolcrab_platform::Support) -> bool {
    support == toolcrab_platform::Support::Available
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_dir;
    use crate::test_support::{FakeBackup, FakePasteboard, PATIENCE, content, excluded, text_from};
    use std::fs;
    use std::sync::TryLockError;
    use std::time::Instant;
    use toolcrab_core::testing::{fake_private_key, fake_token};
    use toolcrab_core::{Command, as_agent};
    use toolcrab_platform::owner_only::temp_path;

    const POLL: Duration = Duration::from_millis(5);

    #[test]
    fn the_watcher_reads_the_marks_of_the_apps_press_engine() {
        let press = toolcrab_core::selection::PressEngine::default();
        let feature = crate::ClipboardFeature::default().with_selection(
            toolcrab_core::selection::SelectionHub::new(|| Err(anyhow::anyhow!("no source"))),
            press.clone(),
        );
        assert!(Arc::ptr_eq(&feature.shared.own_write, &press.marks()));
    }

    #[test]
    fn only_a_source_app_the_os_fully_reports_counts_as_known() {
        use toolcrab_platform::Support;
        assert!(source_known_with(Support::Available));
        assert!(!source_known_with(Support::Limited("platform.limited.x")));
        assert!(!source_known_with(Support::Absent));
    }

    fn start(pasteboard: &FakePasteboard, dir: &std::path::Path) -> ClipboardService {
        ClipboardService::start(
            Box::new(pasteboard.clone()),
            dir.to_path_buf(),
            POLL,
            expiring(),
            excluded,
        )
    }

    /// Settings that save likely passwords marked and expire them, as most tests here need.
    fn expiring() -> Arc<Shared> {
        let shared = Arc::new(Shared::default());
        shared.set_secret_settings(mode(PasswordMode::Expire));
        shared
    }

    fn mode(mode: PasswordMode) -> SecretSettings {
        SecretSettings {
            mode,
            ..SecretSettings::default()
        }
    }

    /// Waits (`PATIENCE` at most) until `done` holds for the entries; returns the last entries
    /// seen.
    fn wait_for(service: &ClipboardService, done: impl Fn(&[Entry]) -> bool) -> Vec<Entry> {
        let deadline = Instant::now() + PATIENCE;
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
        assert_eq!(copied_hint(&text), Label::key("clipboard.notice.text"));
        let link = EntryKind::Link {
            url: "https://example.com".into(),
        };
        assert_eq!(copied_hint(&link), Label::key("clipboard.notice.link"));
        let image = EntryKind::Image {
            file: "a.png".into(),
            sha256: String::new(),
            width: None,
            height: None,
        };
        assert_eq!(copied_hint(&image), Label::key("clipboard.notice.image"));
        let files = |count: usize| EntryKind::Files {
            paths: (0..count)
                .map(|index| PathBuf::from(format!("/tmp/{index}")))
                .collect(),
        };
        for (count, english) in [
            (0, "0 files"),
            (1, "1 file"),
            (2, "2 files"),
            (120, "120 files"),
        ] {
            assert_eq!(
                copied_hint(&files(count)),
                Label::plural("clipboard.notice.files", count as u64)
            );
            assert_eq!(
                toolcrab_ui::i18n::plural("clipboard.notice.files", count as u64, &[]),
                english
            );
        }
        let notice = copied_notice(&text);
        assert_eq!(
            (notice.kind, notice.glyph, notice.text.clone()),
            (
                COPIED_NOTICE,
                Glyph::Clipboard,
                Label::key("clipboard.notice.copied")
            )
        );
        assert!(!format!("{notice:?}").contains("private"));
        assert_eq!(notice.island_switch, Some("notify_copy"));
        for notice in [
            password_notice(),
            password_deleted_notice(),
            password_skipped_notice(),
        ] {
            assert_eq!(
                notice.island_switch, None,
                "password notices follow [clipboard] password_signal, not an island switch"
            );
        }
    }

    #[test]
    fn only_a_paste_refused_by_an_elevated_app_tells_the_user() {
        let elevated = anyhow::Error::new(toolcrab_platform::PasteIntoElevated);
        let notice = paste_failed_notice(&elevated).expect("the elevated app is named");
        assert_eq!(
            (notice.kind, notice.glyph, notice.text.clone()),
            (
                COPIED_NOTICE,
                Glyph::Clipboard,
                Label::key("clipboard.notice.copied")
            )
        );
        assert_eq!(
            notice.detail,
            Some(toolcrab_core::notice::Detail::Text(Label::key(
                "dictation.notice.not_pasted_elevated"
            )))
        );
        assert_eq!(
            notice.island_switch, None,
            "a paste that did not happen shows even with the Copied notices off"
        );
        assert_eq!(
            english(&notice.text),
            toolcrab_ui::i18n::text_in("en", "clipboard.notice.copied", &[])
        );
        assert!(
            paste_failed_notice(&elevated.context("cannot send the paste keys")).is_some(),
            "found under added context"
        );
        assert_eq!(
            paste_failed_notice(&anyhow::anyhow!("the keys could not be sent")),
            None,
            "any other failure only goes to the log"
        );
        assert_eq!(
            paste_failed_notice(&anyhow::anyhow!(
                "Not pasted: the app in front runs as administrator"
            )),
            None,
            "the error's type decides, not its words"
        );
    }

    /// Waits until the service dealt with what `pasteboard` holds now, for checks that
    /// something did NOT happen.
    fn settle(pasteboard: &FakePasteboard) {
        assert!(pasteboard.wait_poll(), "the service polled");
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
        assert_eq!(
            entries[0].source_app.as_ref().and_then(AppId::as_bundle),
            Some("com.apple.Notes")
        );
        assert!(!entries[0].pinned);
        assert!(entries[0].created_at > 1_700_000_000);
        drop(service);
        assert_eq!(saved_texts(&dir), ["hello"]);
    }

    #[test]
    fn each_start_makes_the_history_folder_and_asks_to_exclude_only_it() {
        let root = test_dir("svc-backup");
        let dir = root.join("clipboard");
        let backup = FakeBackup::answering(Ok(()));
        for round in 1..=2 {
            let pasteboard = FakePasteboard::new();
            let service = ClipboardService::start(
                Box::new(pasteboard.clone()),
                dir.clone(),
                POLL,
                expiring(),
                backup.exclude(),
            );
            pasteboard.copy_text(&format!("copy {round}"));
            wait_for(&service, |e| e.len() == round);
        }
        assert_eq!(
            backup.asked(),
            [(dir.clone(), true), (dir.clone(), true)],
            "the existing history folder, once per start, nothing else"
        );
    }

    #[test]
    fn a_failed_or_unsupported_exclusion_still_records_and_saves_copies() {
        for answer in [
            Err(BackupExclusionError::Failed("read-only volume".into())),
            Err(BackupExclusionError::Unsupported),
        ] {
            let dir = test_dir("svc-backup-failed");
            let pasteboard = FakePasteboard::new();
            let backup = FakeBackup::answering(answer);
            let service = ClipboardService::start(
                Box::new(pasteboard.clone()),
                dir.to_path_buf(),
                POLL,
                expiring(),
                backup.exclude(),
            );
            pasteboard.copy_text("still kept");
            wait_for(&service, |e| e.len() == 1);
            drop(service);
            assert_eq!(backup.asked().len(), 1);
            assert_eq!(saved_texts(&dir), ["still kept"]);
        }
    }

    #[test]
    fn content_present_at_start_is_not_recorded() {
        let dir = test_dir("svc-initial");
        let pasteboard = FakePasteboard::new();
        pasteboard.copy_text("was already there");
        let service = start(&pasteboard, &dir);
        settle(&pasteboard);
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
        pasteboard.0.lock().unwrap().1 = content(PasteboardContent::Text("b".into()));
        settle(&pasteboard);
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
    fn a_change_before_the_load_never_overwrites_the_saved_history() {
        // Big pinned texts make the load slow enough that the changes land before it.
        let big = "x".repeat(4 << 20);
        let saved: Vec<Entry> = (0..4)
            .map(|i| Entry {
                pinned: true,
                ..history::tests::text(&format!("p{i}"), &format!("{i}{big}"))
            })
            .collect();
        for round in 0..3 {
            let dir = test_dir(&format!("svc-clear-before-load-{round}"));
            Store::new(dir.to_path_buf()).save(&saved).unwrap();
            let pasteboard = FakePasteboard::new();
            let service = start(&pasteboard, &dir);
            assert_eq!(
                service.clear(false).unwrap().removed,
                0,
                "pinned entries stay"
            );
            let entries = wait_for(&service, |e| e.len() == saved.len());
            assert_eq!(entries.len(), saved.len(), "round {round}");
            drop(service);
            assert_eq!(
                Store::new(dir.to_path_buf()).load().unwrap().entries.len(),
                4
            );
        }
    }

    #[test]
    fn clearing_nothing_writes_nothing() {
        let dir = test_dir("svc-clear-nothing");
        let pasteboard = FakePasteboard::new();
        let service = start(&pasteboard, &dir);
        settle(&pasteboard);
        assert_eq!(service.clear(false).unwrap().removed, 0);
        assert_eq!(service.clear(true).unwrap().removed, 0);
        assert!(!dir.join("history.json").exists());
        pasteboard.copy_text("one");
        wait_for(&service, |e| e.len() == 1);
        assert_eq!(service.clear(true).unwrap().removed, 1);
        assert_eq!(saved_texts(&dir), Vec::<String>::new());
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
    fn concealed_and_transient_copies_are_skipped_in_every_mode() {
        for mode in PasswordMode::ALL {
            let dir = test_dir("svc-concealed");
            let pasteboard = FakePasteboard::new();
            let shared = Arc::new(Shared::default());
            shared.set_secret_settings(super::tests::mode(mode));
            let service = start_with(&pasteboard, &dir, &shared);
            for read in [PasteboardRead::Concealed, PasteboardRead::Transient] {
                pasteboard.copy(read);
                assert!(pasteboard.wait_read(), "{mode:?}");
            }
            copy_from(&service, &pasteboard, "after", None);
            assert_eq!(texts(&service.entries()), ["after"], "{mode:?}");
            assert_eq!(shared.held_password(), None, "{mode:?}: nothing held");
        }
    }

    /// What the old secrets filter dropped, now stored and marked like any likely password.
    fn old_filter_cases() -> Vec<String> {
        vec![
            fake_token(&["gh", "p_"], 36),
            fake_private_key(),
            "user=bob\npassword=hunter2\nhost=db".into(),
            "mysql -u root --password hunter2".into(),
            "a1!xxxxxxxxxxxxxxxxxxxxxxxxx".into(),
            format!("Here is the key: {} thanks", fake_token(&["gh", "p_"], 36)),
        ]
    }

    #[test]
    fn what_the_old_filter_dropped_is_stored_and_marked() {
        let dir = test_dir("svc-secret-stored");
        let pasteboard = FakePasteboard::new();
        let service = start(&pasteboard, &dir);
        let cases = old_filter_cases();
        for case in &cases {
            copy_from(&service, &pasteboard, case, None);
        }
        copy_from(
            &service,
            &pasteboard,
            "An ordinary sentence, no key in it.",
            None,
        );
        let entries = service.entries();
        let mut want: Vec<(String, Option<SecretMark>)> = cases
            .iter()
            .rev()
            .map(|case| (case.clone(), Some(SecretMark::Likely)))
            .collect();
        want.insert(0, ("An ordinary sentence, no key in it.".into(), None));
        assert_eq!(marks(&entries), want);
    }

    #[test]
    fn with_detection_off_secret_looking_copies_are_stored_unmarked() {
        let dir = test_dir("svc-secret-off-stored");
        let pasteboard = FakePasteboard::new();
        let shared = expiring();
        shared.set_secret_settings(mode(PasswordMode::Off));
        let service = start_with(&pasteboard, &dir, &shared);
        for case in old_filter_cases() {
            copy_from(&service, &pasteboard, &case, None);
        }
        let entries = service.entries();
        assert_eq!(entries.len(), old_filter_cases().len());
        assert!(
            entries.iter().all(|entry| entry.secret.is_none()),
            "{entries:?}"
        );
    }

    #[test]
    fn empty_pasteboard_is_skipped() {
        let dir = test_dir("svc-empty");
        let pasteboard = FakePasteboard::new();
        let service = start(&pasteboard, &dir);
        pasteboard.copy(PasteboardRead::Empty);
        settle(&pasteboard);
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
        settle(&pasteboard);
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
        settle(&pasteboard);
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

    fn wait_damage(shared: &Shared) -> Option<LoadDamage> {
        let deadline = Instant::now() + PATIENCE;
        while shared.load_damage().is_none() && Instant::now() < deadline {
            thread::sleep(POLL);
        }
        shared.load_damage()
    }

    #[test]
    fn a_history_that_does_not_load_whole_says_so_and_names_its_kept_file() {
        let dir = test_dir("svc-damage-reset");
        fs::write(dir.join("history.json"), b"{ not json").unwrap();
        let pasteboard = FakePasteboard::new();
        let shared = Arc::new(Shared::default());
        let service = start_with(&pasteboard, &dir, &shared);
        let reset = LoadDamage {
            dropped: None,
            kept: dir.join("history.json.broken"),
        };
        assert_eq!(wait_damage(&shared), Some(reset));
        drop(service);

        let dir = test_dir("svc-damage-partial");
        let good = |id: &str, pinned: bool| {
            serde_json::json!({"id": id, "kind": {"type": "text", "text": id},
                "created_at": 1, "pinned": pinned, "source_app": null})
        };
        let file = serde_json::json!({"version": 1, "entries":
            [good("pin", true), {"id": "bad"}, good("plain", false), 7]});
        let content = serde_json::to_vec(&file).unwrap();
        fs::write(dir.join("history.json"), &content).unwrap();
        let service = start_with(&pasteboard, &dir, &shared);
        let kept = dir.join("history.json.unread");
        let damaged = LoadDamage {
            dropped: Some(2),
            kept: kept.clone(),
        };
        assert_eq!(wait_damage(&shared), Some(damaged));
        let entries = service.entries();
        assert_eq!(texts(&entries), ["pin", "plain"]);
        assert!(entries[0].pinned, "the pin survives");
        let unread = serde_json::json!({"version": 1, "entries": [{"id": "bad"}, 7]});
        assert_eq!(
            fs::read(&kept).unwrap(),
            serde_json::to_vec_pretty(&unread).unwrap(),
            "the unread entries only"
        );
        assert_eq!(
            saved_texts(&dir),
            ["pin", "plain"],
            "saved without the bad ones"
        );
        drop(service);

        let service = start_with(&pasteboard, &dir, &shared);
        wait_for(&service, |e| e.len() == 2);
        assert_eq!(shared.load_damage(), None, "the next start loads it whole");
    }

    #[test]
    fn only_the_users_clear_deletes_what_loads_set_aside() {
        let partial = br#"{"version":1,"entries":[{"id":"bad"}]}"#;
        for all in [false, true] {
            for (name, content, kept_name) in [
                ("reset", &b"{ not json"[..], "history.json.broken"),
                (
                    "newer",
                    &br#"{"version":99,"entries":[]}"#[..],
                    "history.json.broken",
                ),
                ("partial", &partial[..], "history.json.unread"),
            ] {
                let name = format!("{name} all={all}");
                let dir = test_dir(&format!("svc-damage-clear-{name}"));
                fs::write(dir.join("history.json"), content).unwrap();
                let older = dir.join("history.json.broken.7");
                fs::write(&older, br#"{"version":1,"entries":[]}"#).unwrap();
                let pasteboard = FakePasteboard::new();
                let shared = Arc::new(Shared::default());
                let service = start_with(&pasteboard, &dir, &shared);
                let kept = wait_damage(&shared).expect(&name).kept;
                assert_eq!(kept, dir.join(kept_name), "{name}");
                assert_eq!(shared.damaged_files(), 2, "{name}");
                for agent_all in [false, true] {
                    let cleared = as_agent("claude", || service.clear(agent_all)).unwrap();
                    assert_eq!((cleared.removed, cleared.damaged_files), (0, 0), "{name}");
                    assert!(kept.exists(), "{name}: an agent's clear leaves it");
                    assert!(shared.load_damage().is_some(), "{name}: and its notice");
                }
                let cleared = |damaged_files| Cleared {
                    removed: 0,
                    damaged_files,
                };
                assert_eq!(service.clear(all).unwrap(), cleared(2), "{name}");
                assert!(!kept.exists() && !older.exists(), "{name}: both go");
                assert_eq!(shared.load_damage(), None, "{name}: with the notice");
                assert_eq!(shared.damaged_files(), 0, "{name}");
                assert_eq!(service.clear(all).unwrap(), cleared(0), "{name}: again");
                drop(service);
            }
        }
    }

    #[test]
    fn the_users_clear_of_unpinned_entries_deletes_every_damaged_file_and_keeps_the_pins() {
        let dir = test_dir("svc-damage-clear-pinned");
        let good = |id: &str, pinned: bool| {
            serde_json::json!({"id": id, "kind": {"type": "text", "text": id},
                "created_at": 1, "pinned": pinned, "source_app": null})
        };
        let file = serde_json::json!({"version": 1, "entries":
            [good("pin", true), {"id": "bad"}, good("plain", false)]});
        fs::write(dir.join("history.json"), serde_json::to_vec(&file).unwrap()).unwrap();
        let older = dir.join("history.json.unread.1");
        fs::write(&older, br#"{"version":1,"entries":[7]}"#).unwrap();
        let broken = dir.join("history.json.broken");
        fs::write(&broken, b"{ not json").unwrap();
        let pasteboard = FakePasteboard::new();
        let shared = Arc::new(Shared::default());
        let service = start_with(&pasteboard, &dir, &shared);
        let kept = wait_damage(&shared).expect("damaged").kept;
        assert_eq!(kept, dir.join("history.json.unread"));

        assert_eq!(
            service.clear(false).unwrap().removed,
            1,
            "the unpinned entry"
        );
        let entries = service.entries();
        assert_eq!(texts(&entries), ["pin"]);
        assert!(entries[0].pinned, "the pin stays");
        assert!(!kept.exists() && !older.exists(), "every unread copy goes");
        assert_eq!(shared.load_damage(), None, "with its notice");
        assert!(!broken.exists(), "a whole history moved aside goes too");
        drop(service);
    }

    #[test]
    fn a_clear_whose_history_cannot_be_saved_keeps_the_unread_copy_and_its_notice() {
        let good = |id: &str, pinned: bool| {
            serde_json::json!({"id": id, "kind": {"type": "text", "text": id},
                "created_at": 1, "pinned": pinned, "source_app": null})
        };
        for (name, entries, all) in [
            ("pins-only", vec![good("pin", true)], false),
            (
                "unpinned",
                vec![good("pin", true), good("plain", false)],
                false,
            ),
            ("all", vec![good("pin", true)], true),
            ("empty", vec![], false),
        ] {
            let dir = test_dir(&format!("svc-damage-clear-unsaved-{name}"));
            let mut listed = entries.clone();
            listed.push(serde_json::json!({"id": "bad"}));
            let file = serde_json::json!({"version": 1, "entries": listed});
            fs::write(dir.join("history.json"), serde_json::to_vec(&file).unwrap()).unwrap();
            let older = dir.join("history.json.unread.1");
            fs::write(&older, br#"{"version":1,"entries":[7]}"#).unwrap();
            let pasteboard = FakePasteboard::new();
            let shared = Arc::new(Shared::default());
            let service = start_with(&pasteboard, &dir, &shared);
            let kept = wait_damage(&shared).expect(name).kept;
            assert_eq!(kept, dir.join("history.json.unread"), "{name}");

            fs::remove_file(dir.join("history.json")).unwrap();
            fs::create_dir_all(dir.join("history.json").join("blocked")).unwrap();
            assert!(
                service.clear(all).is_err(),
                "{name}: the failed save is told"
            );
            assert!(kept.exists() && older.exists(), "{name}: the copies stay");
            assert!(shared.load_damage().is_some(), "{name}: with their notice");

            fs::remove_dir_all(dir.join("history.json")).unwrap();
            service.clear(all).unwrap();
            assert!(!kept.exists() && !older.exists(), "{name}: saved, they go");
            assert_eq!(shared.load_damage(), None, "{name}");
            assert_eq!(
                service.entries().is_empty(),
                all || entries.is_empty(),
                "{name}"
            );
            drop(service);
        }
    }

    #[test]
    fn next_to_a_broken_copy_a_deleted_entry_takes_its_image_and_the_copys_images_stay() {
        let dir = test_dir("svc-broken-delete");
        let store = Store::new(dir.to_path_buf());
        fs::write(dir.join("history.json.broken"), b"{ not json").unwrap();
        store.write_image("old.png", b"1").unwrap();
        store.write_image("img.png", b"2").unwrap();
        store
            .save(&[
                history::tests::image("img", "h"),
                history::tests::text("t", "x"),
            ])
            .unwrap();
        let pasteboard = FakePasteboard::new();
        let service = start(&pasteboard, &dir);
        wait_for(&service, |e| e.len() == 2);
        assert!(service.delete("img").unwrap());
        drop(service);
        let images: Vec<_> = fs::read_dir(dir.join("images"))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(images, ["old.png"]);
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
            excluded,
        )
    }

    type RuleChanges = Vec<(String, Option<AppRule>)>;

    fn never(app: &str) -> AppRules {
        [(AppId::from(app), AppRule::Never)].into_iter().collect()
    }

    /// Copies `text` from `app` and waits (`PATIENCE` at most) until it is the newest unpinned
    /// entry.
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
            let unpinned: Vec<Entry> = e.iter().filter(|e| !e.pinned).cloned().collect();
            texts(&unpinned).first().map(String::as_str) == Some(text)
        });
    }

    #[test]
    fn a_never_app_is_skipped_and_other_and_unknown_apps_are_saved() {
        let dir = test_dir("svc-rule-skip");
        let pasteboard = FakePasteboard::new();
        let shared = expiring();
        shared.set_app_rules(never("com.banned"));
        let service = start_with(&pasteboard, &dir, &shared);
        pasteboard.copy(text_from("secret", "com.banned"));
        settle(&pasteboard);
        assert_eq!(service.entries(), []);
        assert!(!dir.join("history.json").exists(), "nothing saved");
        copy_from(&service, &pasteboard, "allowed", Some("com.other"));
        copy_from(&service, &pasteboard, "unknown", None);
        assert_eq!(texts(&service.entries()), ["unknown", "allowed"]);
    }

    #[test]
    fn while_paused_no_copy_is_recorded_from_any_app_and_the_history_stays_readable() {
        let dir = test_dir("svc-paused");
        let pasteboard = FakePasteboard::new();
        let shared = expiring();
        let service = start_with(&pasteboard, &dir, &shared);
        copy_from(&service, &pasteboard, "before", Some("com.other"));
        shared.set_paused(true);
        for (text, app) in [
            ("from a vault", Some("com.vault")),
            ("from anywhere", Some("com.other")),
            ("Xk9mP2vL5qWzR7tB", None),
        ] {
            pasteboard.copy(match app {
                Some(app) => text_from(text, app),
                None => content(PasteboardContent::Text(text.into())),
            });
            settle(&pasteboard);
            assert_eq!(texts(&service.entries()), ["before"], "{text}");
        }
        assert_eq!(saved_texts(&dir), ["before"]);
        shared.set_paused(false);
        settle(&pasteboard);
        assert_eq!(
            texts(&service.entries()),
            ["before"],
            "the copy made while paused stays out"
        );
        copy_from(&service, &pasteboard, "after", Some("com.other"));
        assert_eq!(texts(&service.entries()), ["after", "before"]);
        shared.set_app_rules(never("com.vault"));
        pasteboard.copy(text_from("vault again", "com.vault"));
        settle(&pasteboard);
        assert_eq!(
            texts(&service.entries()),
            ["after", "before"],
            "rules apply again"
        );
    }

    #[test]
    fn a_held_password_takes_its_earlier_plain_copy_along_but_not_a_pinned_one() {
        let (password, pinned_one) = ("Xk9mP2vL5qWzR7tB", "Hq7nR4tW9zLp2VbX");
        let dir = test_dir("svc-held-earlier");
        let pasteboard = FakePasteboard::new();
        let shared = Arc::new(Shared::default());
        shared.set_secret_settings(super::tests::mode(PasswordMode::Off));
        let service = start_with(&pasteboard, &dir, &shared);
        for text in [pinned_one, password, "between"] {
            copy_from(&service, &pasteboard, text, Some("com.vault"));
        }
        let pin = service.entries()[2].id.clone();
        assert!(service.set_pinned(&pin, true).unwrap());
        assert!(service.entries().iter().all(|entry| entry.secret.is_none()));

        shared.set_secret_settings(super::tests::mode(PasswordMode::Skip));
        pasteboard.copy(text_from(password, "com.vault"));
        assert!(wait_held(&shared).is_some_and(|held| held.skipped));
        assert_eq!(texts(&service.entries()), [pinned_one, "between"]);
        let saved = fs::read_to_string(dir.join("history.json")).unwrap();
        assert!(!saved.contains(password), "gone from the disk too");

        assert!(shared.keep_held().unwrap(), "Keep brings it back");
        let entries = service.entries();
        assert_eq!(texts(&entries), [pinned_one, password, "between"]);
        assert_eq!(entries[1].secret, Some(SecretMark::Kept));

        pasteboard.copy(text_from(pinned_one, "com.vault"));
        assert!(pasteboard.wait_read());
        copy_from(&service, &pasteboard, "after", None);
        assert!(
            shared.held_password().is_some(),
            "the pinned content is held"
        );
        let entries = service.entries();
        assert_eq!(
            texts(&entries),
            [pinned_one, "after", password, "between"],
            "a pin stays"
        );
        assert_eq!(
            (entries[0].id.as_str(), entries[0].secret),
            (pin.as_str(), None)
        );
    }

    fn media_from(app: Option<&str>, files: bool) -> PasteboardRead {
        PasteboardRead::Content {
            content: if files {
                PasteboardContent::Files(vec![PathBuf::from("/tmp/a.txt")])
            } else {
                PasteboardContent::Image(content::tests::png_header(2, 2))
            },
            source_app: app.map(AppId::from),
            rich: Default::default(),
        }
    }

    #[test]
    fn images_and_files_from_a_never_app_are_not_saved_and_touch_no_disk() {
        let dir = test_dir("svc-rule-media-never");
        let pasteboard = FakePasteboard::new();
        let shared = expiring();
        shared.set_app_rules(never("com.banned"));
        let service = start_with(&pasteboard, &dir, &shared);
        pasteboard.copy(media_from(Some("com.banned"), false));
        assert!(pasteboard.wait_read());
        pasteboard.copy(media_from(Some("com.banned"), true));
        assert!(pasteboard.wait_read());
        copy_from(&service, &pasteboard, "marker", Some("com.other"));
        assert_eq!(texts(&service.entries()), ["marker"], "only the marker");
        assert_eq!(files_in(&dir, "images"), 0, "no PNG written");
        pasteboard.copy(media_from(Some("com.other"), false));
        wait_for(&service, |e| e.len() == 2);
        pasteboard.copy(media_from(None, true));
        let entries = wait_for(&service, |e| e.len() == 3);
        assert_eq!(entries.len(), 3, "other and unknown apps are saved");
        assert_eq!(files_in(&dir, "images"), 1);
    }

    #[test]
    fn images_and_files_from_a_passwords_app_are_stored_without_the_app() {
        let dir = test_dir("svc-rule-media-passwords");
        let pasteboard = FakePasteboard::new();
        let shared = expiring();
        shared.set_app_rules(passwords_rule("com.vault"));
        let service = start_with(&pasteboard, &dir, &shared);
        pasteboard.copy(media_from(Some("com.vault"), false));
        wait_for(&service, |e| e.len() == 1);
        pasteboard.copy(media_from(Some("com.vault"), true));
        let entries = wait_for(&service, |e| e.len() == 2);
        assert_eq!(entries.len(), 2, "both stored");
        assert!(matches!(entries[0].kind, EntryKind::Files { .. }));
        assert!(matches!(entries[1].kind, EntryKind::Image { .. }));
        assert!(
            entries
                .iter()
                .all(|e| e.source_app.is_none() && e.app().is_none() && e.secret.is_none()),
            "the frontmost app is no reliable author of an image or files"
        );
        assert_eq!(shared.held_password(), None);
        drop(service);
        let saved = fs::read_to_string(dir.join("history.json")).unwrap();
        assert!(!saved.contains("com.vault"), "{saved}");
    }

    #[test]
    fn an_old_image_or_files_entry_with_an_app_neither_shows_nor_acts_on_it() {
        let dir = test_dir("svc-old-media-app");
        let old = br#"{"version":1,"entries":[
            {"id":"i","kind":{"type":"image","file":"i.png","sha256":"h","width":1,"height":1},"created_at":5,"pinned":false,"source_app":"com.tinyspeck.slackmacgap"},
            {"id":"f","kind":{"type":"files","paths":["/a"]},"created_at":4,"pinned":false,"source_app":"com.apple.finder"},
            {"id":"t","kind":{"type":"text","text":"x"},"created_at":3,"pinned":false,"source_app":"com.apple.Notes"}]}"#;
        fs::write(dir.join("history.json"), old).unwrap();
        Store::new(dir.to_path_buf())
            .write_image("i.png", b"x")
            .unwrap();
        let pasteboard = FakePasteboard::new();
        let shared = expiring();
        let service = start_with(&pasteboard, &dir, &shared);
        let entries = wait_for(&service, |e| e.len() == 3);
        let apps: Vec<Option<&str>> = entries
            .iter()
            .map(|e| e.app().and_then(AppId::as_bundle))
            .collect();
        assert_eq!(apps, [None, None, Some("com.apple.Notes")]);
        assert_eq!(shared.never_save("i").unwrap(), None);
        assert_eq!(shared.never_save("f").unwrap(), None);
        assert!(shared.app_rules().is_empty());
        assert_eq!(shared.entries().len(), 3);
    }

    #[test]
    fn rules_apply_live_and_the_same_text_from_an_allowed_app_is_saved() {
        let dir = test_dir("svc-rule-live");
        let pasteboard = FakePasteboard::new();
        let shared = expiring();
        let service = start_with(&pasteboard, &dir, &shared);
        copy_from(&service, &pasteboard, "before", Some("com.app"));
        shared.set_app_rule(&"com.app".into(), Some(AppRule::Never));
        pasteboard.copy(text_from("while banned", "com.app"));
        settle(&pasteboard);
        assert_eq!(texts(&service.entries()), ["before"]);
        copy_from(&service, &pasteboard, "while banned", Some("com.allowed"));
        assert_eq!(texts(&service.entries()), ["while banned", "before"]);
        assert_eq!(
            service.entries()[0]
                .source_app
                .as_ref()
                .and_then(AppId::as_bundle),
            Some("com.allowed")
        );
        shared.set_app_rule(&"com.app".into(), None);
        copy_from(&service, &pasteboard, "after", Some("com.app"));
        assert_eq!(
            texts(&service.entries()),
            ["after", "while banned", "before"]
        );
    }

    #[test]
    fn rule_changes_are_reported_once_each_and_survive_a_stop() {
        let shared = expiring();
        let seen: Arc<Mutex<RuleChanges>> = Arc::default();
        let sink = seen.clone();
        shared.set_on_rule_change(Arc::new(move |app, rule| {
            sink.lock().unwrap().push((app.to_string(), rule));
        }));
        shared.set_app_rules(never("com.from-config"));
        shared.set_app_rule(&"com.a".into(), Some(AppRule::Never));
        shared.set_app_rule(&"com.a".into(), Some(AppRule::Never));
        shared.set_app_rule(&"com.a".into(), None);
        shared.set_app_rule(&"com.a".into(), None);
        shared.set_app_rule(&"com.from-config".into(), None);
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
        shared.set_app_rule(&"com.kept".into(), Some(AppRule::Never));
        drop(start_with(&FakePasteboard::new(), &dir, &shared));
        assert_eq!(shared.app_rules(), never("com.kept"));
    }

    #[test]
    fn our_own_write_is_recorded_even_when_the_frontmost_app_is_banned() {
        let dir = test_dir("svc-rule-own");
        let pasteboard = FakePasteboard::new();
        let shared = expiring();
        let service = start_with(&pasteboard, &dir, &shared);
        copy_from(&service, &pasteboard, "older", Some("com.notes"));
        copy_from(&service, &pasteboard, "newer", None);
        shared.set_app_rule(&"com.banned".into(), Some(AppRule::Never));
        shared
            .own_write(
                &pasteboard,
                || {
                    pasteboard.copy(text_from("older", "com.banned"));
                    Ok(())
                },
                || Ok(()),
            )
            .unwrap();
        let entries = wait_for(&service, |e| texts(e) == ["older", "newer"]);
        assert_eq!(texts(&entries), ["older", "newer"]);
        assert_eq!(
            entries[0].source_app.as_ref().and_then(AppId::as_bundle),
            Some("com.notes"),
            "the own write names no source"
        );
    }

    fn plain(text: &str) -> PasteboardRead {
        content(PasteboardContent::Text(text.into()))
    }

    /// A service with `com.never` = never and `com.vault` = passwords, already polling (a
    /// first copy `first` from `com.notes` is in), ready for scripted polls.
    fn front_setup(
        name: &str,
    ) -> (
        toolcrab_core::testing::TempDir,
        FakePasteboard,
        Arc<Shared>,
        ClipboardService,
    ) {
        let dir = test_dir(name);
        let pasteboard = FakePasteboard::new();
        let shared = expiring();
        let mut rules = never("com.never");
        rules.insert("com.vault".into(), AppRule::Passwords);
        shared.set_app_rules(rules);
        let service = start_with(&pasteboard, &dir, &shared);
        copy_from(&service, &pasteboard, "first", Some("com.notes"));
        (dir, pasteboard, shared, service)
    }

    /// Runs one poll with `previous` in front, then the next with `current` in front and
    /// `copy` made just before it; waits until that copy was read.
    fn copy_while_switching(
        pasteboard: &FakePasteboard,
        previous: Option<&str>,
        current: Option<&str>,
        copy: PasteboardRead,
    ) {
        pasteboard.polls(&[(previous, None), (current, Some(copy))]);
        assert!(pasteboard.wait_polls(), "the watcher took both polls");
    }

    #[test]
    fn a_copy_made_around_a_never_app_in_front_is_not_saved() {
        for (previous, current) in [
            (Some("com.never"), Some("com.other")),
            (Some("com.other"), Some("com.never")),
            (Some("com.never"), Some("com.never")),
            (Some("com.never"), None),
            (None, Some("com.never")),
        ] {
            let (dir, pasteboard, _shared, service) = front_setup("svc-front-never");
            copy_while_switching(&pasteboard, previous, current, plain("switch words"));
            copy_from(&service, &pasteboard, "marker", Some("com.notes"));
            assert_eq!(
                texts(&service.entries()),
                ["marker", "first"],
                "{previous:?} then {current:?}"
            );
            drop(service);
            let saved = fs::read_to_string(dir.join("history.json")).unwrap();
            assert!(!saved.contains("switch words"), "{saved}");
        }
    }

    #[test]
    fn images_and_files_made_around_a_never_app_in_front_are_not_saved() {
        let (dir, pasteboard, _shared, service) = front_setup("svc-front-never-media");
        for files in [false, true] {
            let copy = media_from(None, files);
            copy_while_switching(&pasteboard, Some("com.never"), Some("com.other"), copy);
        }
        copy_from(&service, &pasteboard, "marker", Some("com.notes"));
        assert_eq!(texts(&service.entries()), ["marker", "first"]);
        assert_eq!(files_in(&dir, "images"), 0, "no PNG written");
    }

    #[test]
    fn a_likely_password_made_around_a_passwords_app_in_front_is_held() {
        for (previous, current) in [
            (Some("com.vault"), Some("com.other")),
            (Some("com.other"), Some("com.vault")),
            (Some("com.vault"), None),
        ] {
            let (_dir, pasteboard, shared, service) = front_setup("svc-front-vault");
            copy_while_switching(&pasteboard, previous, current, plain(PASSWORD));
            let held = wait_held(&shared).expect("held back");
            assert_eq!(
                held.app,
                current.map(AppId::from),
                "named after the app in front now"
            );
            assert_eq!(texts(&service.entries()), ["first"], "not kept");
            copy_while_switching(&pasteboard, previous, current, plain("user name"));
            let entries = wait_for(&service, |e| e.len() == 2);
            assert_eq!(
                texts(&entries),
                ["user name", "first"],
                "other copies are saved"
            );
            assert_eq!(
                entries[0].source_app.as_ref().and_then(AppId::as_bundle),
                current
            );
        }
    }

    #[test]
    fn when_both_apps_pass_the_entry_names_the_app_in_front_now() {
        for (previous, current) in [
            (Some("com.a"), Some("com.b")),
            (Some("com.a"), Some("com.a")),
            (Some("com.a"), None),
            (None, Some("com.b")),
            (None, None),
        ] {
            let (_dir, pasteboard, _shared, service) = front_setup("svc-front-pass");
            copy_while_switching(&pasteboard, previous, current, plain("words"));
            let entries = wait_for(&service, |e| e.len() == 2);
            assert_eq!(texts(&entries), ["words", "first"]);
            assert_eq!(
                entries[0].source_app.as_ref().and_then(AppId::as_bundle),
                current,
                "{previous:?}"
            );
        }
    }

    #[test]
    fn an_app_that_names_itself_as_the_source_decides_alone() {
        let (_dir, pasteboard, _shared, service) = front_setup("svc-front-declared");
        let declared = text_from("declared", "com.notes");
        copy_while_switching(&pasteboard, Some("com.never"), Some("com.vault"), declared);
        let entries = wait_for(&service, |e| e.len() == 2);
        assert_eq!(texts(&entries), ["declared", "first"]);
        assert_eq!(
            entries[0].source_app.as_ref().and_then(AppId::as_bundle),
            Some("com.notes")
        );
        let banned = text_from("banned", "com.never");
        copy_while_switching(&pasteboard, Some("com.a"), Some("com.b"), banned);
        copy_from(&service, &pasteboard, "marker", Some("com.notes"));
        assert_eq!(texts(&service.entries()), ["marker", "declared", "first"]);
    }

    #[test]
    fn our_own_write_is_recorded_whichever_apps_were_in_front() {
        let (_dir, pasteboard, shared, service) = front_setup("svc-front-own");
        pasteboard.polls(&[(Some("com.never"), None)]);
        assert!(pasteboard.wait_polls());
        shared
            .own_write(
                &pasteboard,
                || {
                    pasteboard.copy(plain(PASSWORD));
                    Ok(())
                },
                || Ok(()),
            )
            .unwrap();
        let entries = wait_for(&service, |e| e.len() == 2);
        assert_eq!(texts(&entries), [PASSWORD, "first"]);
        assert_eq!(entries[0].source_app, None, "the own write names no app");
        assert_eq!(shared.held_password(), None);
    }

    /// A service with `a` (app `com.x`, oldest), `b` (pinned, rich, `com.x`), an image copied
    /// while `com.x` was in front (so no app) and `d` (no app, newest): shown as b, d, image, a.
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
        let shared = expiring();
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
        assert_eq!(
            shared
                .never_save(&b.id)
                .unwrap()
                .as_ref()
                .and_then(AppId::as_bundle),
            Some("com.x")
        );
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
        assert_eq!(
            shared.never_save(&image.id).unwrap(),
            None,
            "an image names no app"
        );
        let oldest = service.entries()[3].clone();
        assert_eq!(oldest.app().and_then(AppId::as_bundle), Some("com.x"));
        shared.never_save(&oldest.id).unwrap();
        assert_eq!(copy_order_ids(&shared).len(), 3);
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
        let (b, a) = (entries[0].id.clone(), entries[3].id.clone());
        shared.never_save(&b).unwrap();
        shared.never_save(&a).unwrap();
        assert_eq!(
            files_in(&dir, "rich"),
            0,
            "the first one's files are deleted"
        );
        assert!(shared.undo_never_save().unwrap());
        let ids: Vec<String> = shared.entries().into_iter().map(|e| e.id).collect();
        assert!(ids.contains(&a) && !ids.contains(&b));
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

    fn held(shared: &Shared) -> Option<(String, usize)> {
        shared.agent_delete().map(|held| (held.agent, held.count))
    }

    #[test]
    fn an_agent_delete_is_held_and_undo_brings_it_back_exactly() {
        let (dir, _pasteboard, shared, service) = never_save_setup("svc-agent-one");
        let before = shared.entries();
        let order = copy_order_ids(&shared);
        let b = before[0].clone();
        assert!(b.pinned && b.has_rich());
        let started = Instant::now();
        assert!(as_agent("claude", || service.delete(&b.id)).unwrap());
        assert!(shared.entries().iter().all(|entry| entry.id != b.id));
        assert_eq!(files_in(&dir, "rich"), 2, "the files wait for the undo");
        let saved = fs::read_to_string(dir.join("history.json")).unwrap();
        assert!(!saved.contains(&b.id), "saved without it");
        let hold = shared.agent_delete().unwrap();
        assert_eq!((hold.agent.as_str(), hold.count), ("claude", 1));
        assert!(hold.until >= started + AGENT_UNDO_WINDOW);

        assert_eq!(shared.undo_agent_delete().unwrap(), 1);
        assert_eq!(shared.entries(), before, "same id, pin, time, formatting");
        assert_eq!(copy_order_ids(&shared), order);
        assert_eq!(files_in(&dir, "rich"), 2);
        assert_eq!(shared.agent_delete(), None);
        assert_eq!(shared.undo_agent_delete().unwrap(), 0, "only once");
    }

    #[test]
    fn an_agent_clear_with_or_without_all_comes_back_in_order() {
        for all in [false, true] {
            let (dir, _pasteboard, shared, service) =
                never_save_setup(&format!("svc-agent-clear-{all}"));
            let before = shared.entries();
            let order = copy_order_ids(&shared);
            let removed = as_agent("claude", || service.clear(all)).unwrap().removed;
            assert_eq!(removed, if all { 4 } else { 3 });
            assert_eq!(shared.entries().len(), 4 - removed);
            assert_eq!(held(&shared), Some(("claude".into(), removed)));
            assert_eq!((files_in(&dir, "images"), files_in(&dir, "rich")), (1, 2));
            assert_eq!(shared.undo_agent_delete().unwrap(), removed);
            assert_eq!(shared.entries(), before);
            assert_eq!(copy_order_ids(&shared), order);
        }
    }

    #[test]
    fn an_agent_hold_ends_at_its_window_and_its_files_go() {
        let (dir, _pasteboard, shared, service) = never_save_setup("svc-agent-end");
        as_agent("claude", || service.clear(true)).unwrap();
        let until = shared.agent_delete().unwrap().until;
        shared.end_expired_agent_hold(until - Duration::from_secs(1));
        assert!(shared.agent_delete().is_some(), "window - 1 s");
        shared.end_expired_agent_hold(until);
        assert_eq!(shared.agent_delete(), None);
        assert_eq!((files_in(&dir, "images"), files_in(&dir, "rich")), (0, 0));
        assert_eq!(shared.undo_agent_delete().unwrap(), 0);
        assert_eq!(service.entries(), []);
    }

    #[test]
    fn the_same_agent_adds_to_its_hold_and_another_agent_ends_it() {
        let (dir, _pasteboard, shared, service) = never_save_setup("svc-agent-two");
        let e = service.entries();
        as_agent("claude", || service.delete(&e[0].id)).unwrap();
        let first = shared.agent_delete().unwrap().until;
        as_agent("claude", || service.delete(&e[3].id)).unwrap();
        assert_eq!(held(&shared), Some(("claude".into(), 2)));
        assert!(
            shared.agent_delete().unwrap().until >= first,
            "the window restarts"
        );
        as_agent("codex", || service.delete(&e[1].id)).unwrap();
        assert_eq!(held(&shared), Some(("codex".into(), 1)));
        assert_eq!(files_in(&dir, "rich"), 0, "claude's hold is gone");
        assert_eq!(shared.undo_agent_delete().unwrap(), 1);
        let ids: Vec<String> = service.entries().into_iter().map(|e| e.id).collect();
        assert_eq!(ids, [e[1].id.clone(), e[2].id.clone()]);

        as_agent("claude", || service.delete(&e[1].id)).unwrap();
        shared.end_agent_delete();
        assert_eq!(shared.undo_agent_delete().unwrap(), 0);
        assert_eq!(service.entries().len(), 1);
    }

    #[test]
    fn a_user_delete_or_clear_holds_nothing() {
        let (dir, _pasteboard, shared, service) = never_save_setup("svc-agent-user");
        let b = service.entries()[0].id.clone();
        assert!(service.delete(&b).unwrap());
        assert_eq!(shared.agent_delete(), None);
        assert_eq!(files_in(&dir, "rich"), 0);
        as_agent("claude", || ());
        assert_eq!(
            service.clear(true).unwrap().removed,
            3,
            "after the agent's scope"
        );
        assert_eq!(shared.agent_delete(), None);
        assert_eq!(files_in(&dir, "images"), 0);
    }

    #[test]
    fn stopping_or_a_restart_leaves_nothing_held_and_no_stray_files() {
        let (dir, _pasteboard, _shared, service) = never_save_setup("svc-agent-stop");
        let b = service.entries()[0].id.clone();
        as_agent("claude", || service.delete(&b)).unwrap();
        let restarted = Arc::<Shared>::default();
        let next = start_with(&FakePasteboard::new(), &dir, &restarted);
        wait_for(&next, |e| e.len() == 3);
        assert_eq!(restarted.agent_delete(), None);
        assert_eq!((files_in(&dir, "images"), files_in(&dir, "rich")), (1, 0));
        drop(next);

        let (dir, _pasteboard, shared, quitting) = never_save_setup("svc-agent-quit");
        as_agent("claude", || quitting.clear(true)).unwrap();
        drop(quitting);
        assert_eq!(shared.agent_delete(), None);
        assert_eq!((files_in(&dir, "images"), files_in(&dir, "rich")), (0, 0));
        drop(service);
    }

    #[test]
    fn never_save_undo_and_an_agent_hold_leave_each_other_alone() {
        for agent_first in [true, false] {
            let (_dir, _pasteboard, shared, service) =
                never_save_setup(&format!("svc-agent-never-{agent_first}"));
            let before = shared.entries();
            let e = before.clone();
            let agent = || as_agent("claude", || service.delete(&e[2].id)).unwrap();
            if agent_first {
                agent();
                shared.never_save(&e[0].id).unwrap();
            } else {
                shared.never_save(&e[0].id).unwrap();
                agent();
            }
            assert_eq!(held(&shared), Some(("claude".into(), 1)));
            if agent_first {
                assert!(shared.undo_never_save().unwrap());
                assert_eq!(shared.undo_agent_delete().unwrap(), 1);
            } else {
                assert_eq!(shared.undo_agent_delete().unwrap(), 1);
                assert!(shared.undo_never_save().unwrap());
            }
            assert_eq!(shared.entries(), before);
        }
    }

    #[test]
    fn a_held_password_and_an_agent_hold_leave_each_other_alone() {
        for agent_first in [true, false] {
            let dir = test_dir(&format!("svc-agent-password-{agent_first}"));
            let pasteboard = FakePasteboard::new();
            let shared = expiring();
            shared.set_app_rules(passwords_rule("com.vault"));
            let service = start_with(&pasteboard, &dir, &shared);
            copy_from(&service, &pasteboard, "older", None);
            let older = service.entries()[0].id.clone();
            let agent = || as_agent("claude", || service.delete(&older)).unwrap();
            if agent_first {
                agent();
            }
            pasteboard.copy(text_from(PASSWORD, "com.vault"));
            let deadline = Instant::now() + PATIENCE;
            while shared.held_password_app().is_none() && Instant::now() < deadline {
                thread::sleep(POLL);
            }
            if !agent_first {
                agent();
            }
            assert_eq!(shared.held_password_app().as_deref(), Some("com.vault"));
            assert_eq!(held(&shared), Some(("claude".into(), 1)));
            assert!(service.entries().is_empty(), "neither is listed");
            if agent_first {
                assert!(shared.keep_held().unwrap());
                assert_eq!(shared.undo_agent_delete().unwrap(), 1);
            } else {
                assert_eq!(shared.undo_agent_delete().unwrap(), 1);
                assert!(shared.undo_never_save().unwrap());
            }
            assert_eq!(texts(&service.entries()), [PASSWORD, "older"]);
        }
    }

    #[test]
    fn undo_after_an_agent_delete_skips_content_copied_again() {
        let (dir, pasteboard, shared, service) = never_save_setup("svc-agent-dup");
        let before = service.entries();
        as_agent("claude", || service.clear(false)).unwrap();
        copy_from(&service, &pasteboard, "d", None);
        let again = service.entries()[1].id.clone();
        assert_eq!(texts(&service.entries())[1], "d", "after the pinned b");
        assert_eq!(
            shared.undo_agent_delete().unwrap(),
            2,
            "d stays the newer copy"
        );
        let entries = service.entries();
        assert_eq!(texts(&entries).iter().filter(|t| *t == "d").count(), 1);
        assert!(entries.iter().any(|e| e.id == again));
        assert_eq!(entries.len(), before.len());
        assert_eq!(files_in(&dir, "images"), 1);
    }

    /// A service loaded with a full unpinned part: u1 (newest) … u50, each with `rich/u<i>.html`.
    fn full_history(
        name: &str,
    ) -> (
        toolcrab_core::testing::TempDir,
        FakePasteboard,
        Arc<Shared>,
        ClipboardService,
    ) {
        let dir = test_dir(name);
        fs::create_dir_all(dir.join("rich")).unwrap();
        let entries: Vec<serde_json::Value> = (1..=MAX_UNPINNED)
            .map(|i| {
                let mut entry =
                    saved_entry(&format!("u{i}"), &format!("u{i}"), i as u64, false, None);
                entry["rich"] = serde_json::json!({ "html": format!("u{i}.html") });
                entry["source_app"] = "com.old".into();
                fs::write(dir.join("rich").join(format!("u{i}.html")), b"<b>u</b>").unwrap();
                entry
            })
            .collect();
        write_history(&dir, &entries);
        let pasteboard = FakePasteboard::new();
        let shared = expiring();
        let service = start_with(&pasteboard, &dir, &shared);
        wait_for(&service, |e| e.len() == MAX_UNPINNED);
        (dir, pasteboard, shared, service)
    }

    fn rich_files(dir: &std::path::Path, ids: impl IntoIterator<Item = usize>) -> Vec<bool> {
        ids.into_iter()
            .map(|i| dir.join("rich").join(format!("u{i}.html")).exists())
            .collect()
    }

    #[test]
    fn undo_applies_the_limit_once_so_no_live_entry_is_lost() {
        let (dir, pasteboard, shared, service) = full_history("svc-agent-limit");
        as_agent("claude", || service.delete("u49")).unwrap();
        as_agent("claude", || service.delete("u50")).unwrap();
        copy_from(&service, &pasteboard, "n1", None);
        copy_from(&service, &pasteboard, "n2", None);
        assert_eq!(
            shared.undo_agent_delete().unwrap(),
            0,
            "both are the oldest"
        );
        let mut expected = vec!["n2".to_string(), "n1".to_string()];
        expected.extend((1..=48).map(|i| format!("u{i}")));
        assert_eq!(texts(&service.entries()), expected);
        assert!(rich_files(&dir, 1..=48).into_iter().all(|kept| kept));
        assert_eq!(rich_files(&dir, 49..=50), [false, false]);
    }

    #[test]
    fn undo_of_a_hold_larger_than_the_free_room_drops_the_oldest_held() {
        let (dir, pasteboard, shared, service) = full_history("svc-agent-room");
        assert_eq!(
            as_agent("claude", || service.clear(false)).unwrap().removed,
            50
        );
        for text in ["n1", "n2", "n3"] {
            copy_from(&service, &pasteboard, text, None);
        }
        assert_eq!(shared.undo_agent_delete().unwrap(), 47);
        let mut expected = vec!["n3".to_string(), "n2".to_string(), "n1".to_string()];
        expected.extend((1..=47).map(|i| format!("u{i}")));
        assert_eq!(texts(&service.entries()), expected);
        assert!(rich_files(&dir, 1..=47).into_iter().all(|kept| kept));
        assert_eq!(rich_files(&dir, 48..=50), [false, false, false]);
    }

    /// Adds `count` new entries as copies would.
    fn add_copies(shared: &Shared, count: usize) {
        let mut history = lock(&shared.history);
        for i in 0..count {
            let id = format!("n{i}");
            history.add(history::tests::text(&id, &id));
        }
    }

    #[test]
    fn undo_says_whether_the_limit_left_the_entry_in_the_history() {
        let cases = [
            ("one under the limit", "u50", false, Some("u49"), 0, true),
            ("at the limit", "u50", false, None, 0, true),
            ("at the limit again", "u50", false, Some("u49"), 1, true),
            ("one over", "u50", false, None, 1, false),
            ("many over", "u50", false, None, MAX_UNPINNED, false),
            ("a newer one", "u10", false, None, 1, true),
            ("a pinned one", "u50", true, None, MAX_UNPINNED, true),
        ];
        for (case, id, pinned, deleted, copies, back) in cases {
            let (_dir, _pasteboard, shared, service) = full_history("svc-undo-limit");
            assert!(service.set_pinned(id, pinned).unwrap());
            assert!(shared.never_save(id).unwrap().is_some(), "{case}");
            if let Some(deleted) = deleted {
                assert!(service.delete(deleted).unwrap(), "{case}");
            }
            add_copies(&shared, copies);
            let notices = notices_of(&shared);

            assert_eq!(shared.undo_never_save().unwrap(), back, "{case}");
            let listed = service.entries().iter().any(|entry| entry.id == id);
            assert_eq!(listed, back, "{case}");
            let expected = (!back).then(not_restored_notice);
            let shown: Vec<Notice> = notices.try_iter().collect();
            assert_eq!(shown, Vec::from_iter(expected), "{case}");
            assert!(shared.app_rules().is_empty(), "{case}: the rule goes");
        }
    }

    #[test]
    fn undo_of_content_copied_again_shows_no_notice() {
        let (_dir, _pasteboard, shared, _service) = full_history("svc-undo-again");
        shared.never_save("u50").unwrap();
        lock(&shared.history).add(history::tests::text("again", "u50"));
        let notices = notices_of(&shared);
        assert!(!shared.undo_never_save().unwrap());
        assert_eq!(notices.try_iter().count(), 0, "its content is listed");
    }

    #[test]
    fn undo_of_an_agent_delete_tells_when_the_limit_dropped_one() {
        for (copies, back) in [(0, 2), (1, 1), (2, 0)] {
            let (_dir, _pasteboard, shared, service) = full_history("svc-agent-told");
            for id in ["u49", "u50"] {
                as_agent("claude", || service.delete(id)).unwrap();
            }
            add_copies(&shared, copies);
            let notices = notices_of(&shared);
            assert_eq!(shared.undo_agent_delete().unwrap(), back, "{copies} copies");
            let expected = (back < 2).then(not_restored_notice);
            let shown: Vec<Notice> = notices.try_iter().collect();
            assert_eq!(shown, Vec::from_iter(expected), "{copies} copies");
        }
    }

    #[test]
    fn keep_tells_when_the_limit_dropped_the_password_at_once() {
        for (copies, kept) in [(MAX_UNPINNED - 1, true), (MAX_UNPINNED, false)] {
            let dir = test_dir("svc-keep-limit");
            let shared = Arc::new(Shared::default());
            shared.set_secret_settings(mode(PasswordMode::Skip));
            let pasteboard = FakePasteboard::new();
            let _service = start_with(&pasteboard, &dir, &shared);
            assert!(pasteboard.wait_poll(), "the history loaded");
            let taken = lock(&shared.history).taken_new(history::tests::text("pw", PASSWORD));
            shared.hold(Pending {
                taken,
                app: None,
                why: Why::Password {
                    until: Instant::now() + PATIENCE,
                    skipped: true,
                },
                rich: RichText::default(),
            });
            add_copies(&shared, copies);
            let notices = notices_of(&shared);
            assert_eq!(shared.keep_held().unwrap(), kept, "{copies} copies");
            let expected = (!kept).then(password_skipped_notice);
            let shown: Vec<Notice> = notices.try_iter().collect();
            assert_eq!(shown, Vec::from_iter(expected), "{copies} copies");
        }
    }

    #[test]
    fn a_hold_whose_save_fails_still_reaches_the_ui() {
        let (dir, pasteboard, shared, service) = never_save_setup("svc-agent-save-fail");
        // The watcher notifies after the setup's last copy shows in the entries.
        assert!(pasteboard.wait_poll(), "the setup's last copy handled");
        let changes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = changes.clone();
        shared.set_on_change(Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }));
        fs::remove_file(dir.join("history.json")).unwrap();
        fs::create_dir_all(dir.join("history.json").join("blocked")).unwrap();
        let b = service.entries()[0].id.clone();
        assert!(as_agent("claude", || service.delete(&b)).is_err());
        assert_eq!(held(&shared), Some(("claude".into(), 1)));
        assert_eq!(changes.load(Ordering::SeqCst), 1);
    }

    /// Makes every save of `history.json` fail and leaves the file itself alone: its temp file
    /// is a folder.
    fn block_saves(dir: &std::path::Path) {
        fs::create_dir_all(temp_path(&dir.join("history.json")).join("blocked")).unwrap();
    }

    fn unblock_saves(dir: &std::path::Path) {
        fs::remove_dir_all(temp_path(&dir.join("history.json"))).unwrap();
    }

    /// The files the entries of `history.json` on disk name.
    fn saved_files(dir: &std::path::Path) -> Vec<String> {
        let json: serde_json::Value =
            serde_json::from_slice(&fs::read(dir.join("history.json")).unwrap()).unwrap();
        json["entries"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|entry| {
                serde_json::from_value::<Entry>(entry.clone())
                    .unwrap()
                    .owned_files()
            })
            .collect()
    }

    /// A history whose saving is off for the run, as after a damaged load that could keep nothing
    /// aside: `new` (`rich/new.html`), `pic` (`images/pic.png`) and `old` (`rich/old.html`, app
    /// `com.x`).
    fn unsaved_setup(
        name: &str,
    ) -> (
        toolcrab_core::testing::TempDir,
        FakePasteboard,
        Arc<Shared>,
        ClipboardService,
    ) {
        let dir = test_dir(name);
        write_unsaved_history(&dir, &[]);
        let pasteboard = FakePasteboard::new();
        let shared = expiring();
        let service = start_with(&pasteboard, &dir, &shared);
        wait_for(&service, |e| e.len() == 3);
        shared.save_enabled.store(false, Ordering::SeqCst);
        (dir, pasteboard, shared, service)
    }

    const UNSAVED_FILES: [&str; 3] = ["rich/new.html", "images/pic.png", "rich/old.html"];

    /// Writes three entries with their files, and `more` entries after them.
    fn write_unsaved_history(dir: &std::path::Path, more: &[serde_json::Value]) {
        let mut new = saved_entry("new", "new", 1, false, None);
        new["rich"] = serde_json::json!({ "html": "new.html" });
        let mut pic = saved_entry("pic", "", 2, false, None);
        pic["kind"] = serde_json::json!({ "type": "image", "file": "pic.png", "sha256": "h",
            "width": 1, "height": 1 });
        let mut old = saved_entry("old", "old", 3, false, None);
        old["rich"] = serde_json::json!({ "html": "old.html" });
        old["source_app"] = "com.x".into();
        write_history(dir, &[&[new, pic, old], more].concat());
        for file in UNSAVED_FILES {
            let path = dir.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"x").unwrap();
        }
    }

    fn assert_unsaved_files(dir: &std::path::Path, when: &str) {
        for file in UNSAVED_FILES {
            assert!(dir.join(file).exists(), "{when}: {file} is still named");
        }
    }

    #[test]
    fn while_saving_is_off_only_a_removal_deletes_a_file_the_saved_history_names() {
        type Change = fn(&FakePasteboard, &Arc<Shared>, &ClipboardService);
        let changes: [(&str, usize, Change); 4] = [
            ("agent, undone", 3, |_, shared, service| {
                as_agent("claude", || service.clear(true)).unwrap();
                assert_eq!(shared.undo_agent_delete().unwrap(), 3);
            }),
            ("rule, undone", 3, |_, shared, _| {
                assert!(shared.never_save("old").unwrap().is_some());
                assert!(shared.undo_never_save().unwrap());
            }),
            ("replaced", 3, |pasteboard, _, service| {
                pasteboard.copy(formatted_copy("old", "<b>two</b>"));
                wait_for(service, |e| e[0].id == "old");
                assert!(pasteboard.wait_poll(), "the copy handled");
            }),
            ("evicted", MAX_UNPINNED, |pasteboard, _, service| {
                for i in 0..MAX_UNPINNED {
                    copy_from(service, pasteboard, &format!("n{i}"), None);
                }
                assert!(pasteboard.wait_poll(), "the last copy handled");
            }),
        ];
        for (name, left, change) in changes {
            let (dir, pasteboard, shared, service) = unsaved_setup(&format!("svc-off-{name}"));
            let index = fs::read(dir.join("history.json")).unwrap();
            change(&pasteboard, &shared, &service);
            assert_eq!(service.entries().len(), left, "{name}: the change applies");
            assert_unsaved_files(&dir, name);
            assert_eq!(
                fs::read(dir.join("history.json")).unwrap(),
                index,
                "{name}: nothing saved"
            );
            drop(service);
            assert_unsaved_files(&dir, &format!("{name}, stopped"));

            let next = start(&FakePasteboard::new(), &dir);
            let entries = wait_for(&next, |e| e.len() == 3);
            assert_eq!(entries.len(), 3, "{name}: the next start has all entries");
            assert_unsaved_files(&dir, &format!("{name}, started again"));
            assert!(next.delete("old").unwrap());
            assert!(
                !dir.join("rich/old.html").exists(),
                "{name}: saved again, a deleted entry takes its file"
            );
        }
    }

    /// How saves end in a test.
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Saving {
        On,
        Off,
        Fails,
    }

    impl Saving {
        const ALL: [Self; 3] = [Self::On, Self::Off, Self::Fails];

        fn apply(self, dir: &std::path::Path, shared: &Shared) {
            match self {
                Self::On => {}
                Self::Off => shared.save_enabled.store(false, Ordering::SeqCst),
                Self::Fails => block_saves(dir),
            }
        }

        fn end(self, dir: &std::path::Path) {
            if self == Self::Fails {
                unblock_saves(dir);
            }
        }
    }

    /// Every file in `images/` and `rich/`, sorted.
    fn all_files(dir: &std::path::Path) -> Vec<String> {
        let mut files = Vec::new();
        for sub in ["images", "rich"] {
            for file in fs::read_dir(dir.join(sub)).into_iter().flatten() {
                let name = file.unwrap().file_name().into_string().unwrap();
                files.push(format!("{sub}/{name}"));
            }
        }
        files.sort();
        files
    }

    /// [`unsaved_setup`] with saves that end as `saving` says.
    fn removal_setup(
        name: &str,
        saving: Saving,
    ) -> (
        toolcrab_core::testing::TempDir,
        FakePasteboard,
        Arc<Shared>,
        ClipboardService,
    ) {
        let (dir, pasteboard, shared, service) = unsaved_setup(&format!("{name}-{saving:?}"));
        shared.save_enabled.store(true, Ordering::SeqCst);
        saving.apply(&dir, &shared);
        (dir, pasteboard, shared, service)
    }

    #[test]
    fn a_removed_entry_takes_every_file_of_its_own_however_the_save_ends() {
        type Remove = fn(&FakePasteboard, &Arc<Shared>, &ClipboardService);
        const NEW: &str = "rich/new.html";
        const OLD: &str = "rich/old.html";
        const PIC: &str = "images/pic.png";
        let removals: [(&str, &[&str], Remove); 9] = [
            ("delete-text", &[PIC, NEW], |_, _, service| {
                let _ = service.delete("old");
            }),
            ("delete-image", &[NEW, OLD], |_, _, service| {
                let _ = service.delete("pic");
            }),
            ("clear", &[], |_, _, service| {
                let _ = service.clear(false);
            }),
            ("clear-beside-a-pin", &[OLD], |_, _, service| {
                let _ = service.set_pinned("old", true);
                let _ = service.clear(false);
            }),
            ("clear-all", &[], |_, _, service| {
                let _ = service.set_pinned("old", true);
                let _ = service.clear(true);
            }),
            ("agent", &[OLD], |_, shared, service| {
                for id in ["pic", "new"] {
                    let _ = as_agent("claude", || service.delete(id));
                }
                assert!(service.image_path("pic.png").unwrap().exists(), "held");
                shared.end_agent_delete();
            }),
            ("reformatted", &[PIC, NEW], |pasteboard, _, service| {
                pasteboard.copy(formatted_copy("old", "<b>two</b>"));
                wait_for(service, |e| e[0].id == "old");
                assert!(pasteboard.wait_poll(), "the copy handled");
                let _ = service.delete("old");
            }),
            ("evicted-then-clear", &[], |pasteboard, _, service| {
                for i in 0..MAX_UNPINNED {
                    copy_from(service, pasteboard, &format!("n{i}"), None);
                }
                assert!(pasteboard.wait_poll(), "the last copy handled");
                let _ = service.clear(false);
            }),
            (
                "copied-again-then-undone",
                &[PIC, NEW],
                |pasteboard, shared, service| {
                    let _ = as_agent("claude", || service.delete("old"));
                    pasteboard.copy(formatted_copy("old", "<b>two</b>"));
                    let copied = wait_for(service, |e| e.len() == 3);
                    assert!(pasteboard.wait_poll(), "the copy handled");
                    let _ = shared.undo_agent_delete();
                    let _ = service.delete(&copied[0].id);
                },
            ),
        ];
        for saving in Saving::ALL {
            for (name, left, remove) in removals {
                let case = format!("{name}, saving {saving:?}");
                let (dir, pasteboard, shared, service) =
                    removal_setup(&format!("svc-remove-{name}"), saving);
                remove(&pasteboard, &shared, &service);
                assert_eq!(all_files(&dir), left, "{case}");
                drop(service);
                assert_eq!(all_files(&dir), left, "{case}, stopped");

                saving.end(&dir);
                let fake = FakePasteboard::new();
                let next = start(&fake, &dir);
                assert!(fake.wait_poll(), "{case}: loaded");
                for file in next.entries().iter().flat_map(Entry::owned_files) {
                    let there = all_files(&dir).iter().any(|path| path.ends_with(&file));
                    assert!(there, "{case}: the next start shows no broken entry");
                }
            }
        }
    }

    #[test]
    fn an_entry_under_an_app_rule_takes_its_files_when_the_undo_ends() {
        for saving in [Saving::On, Saving::Off] {
            for rule in [AppRule::Never, AppRule::Passwords] {
                let case = format!("{rule:?}, saving {saving:?}");
                let (dir, _pasteboard, shared, _service) =
                    removal_setup(&format!("svc-remove-rule-{rule:?}"), saving);
                assert!(shared.take_with_rule("old", rule).unwrap().is_some());
                assert_unsaved_files(&dir, &case);
                shared.finish_never_save();
                assert_eq!(
                    all_files(&dir),
                    ["images/pic.png", "rich/new.html"],
                    "{case}"
                );
            }
        }
    }

    #[test]
    fn an_app_rule_whose_save_fails_changes_nothing() {
        let (dir, _pasteboard, shared, service) = removal_setup("svc-rule-fails", Saving::Fails);
        let before = service.entries();
        assert!(shared.never_save("old").is_err());
        assert_eq!(service.entries(), before);
        assert!(shared.app_rules().is_empty());
        assert!(!shared.undo_never_save().unwrap(), "nothing is held");
        assert_unsaved_files(&dir, "still listed");
    }

    #[test]
    fn a_held_entry_comes_back_whole_after_the_user_cleared_the_rest() {
        for saving in Saving::ALL {
            let (dir, _pasteboard, shared, service) = removal_setup("svc-hold-clear", saving);
            let before = service.entries();
            for id in ["pic", "old"] {
                let _ = as_agent("claude", || service.delete(id));
            }
            let _ = service.clear(true);
            assert_eq!(
                all_files(&dir),
                ["images/pic.png", "rich/old.html"],
                "{saving:?}"
            );
            let _ = shared.undo_agent_delete();
            assert_eq!(service.entries(), before[1..], "{saving:?}");
            assert_eq!(
                all_files(&dir),
                ["images/pic.png", "rich/old.html"],
                "{saving:?}: back with its files"
            );
        }
    }

    #[test]
    fn a_held_back_password_takes_the_files_of_its_earlier_copy() {
        for saving in Saving::ALL {
            let dir = test_dir(&format!("svc-remove-password-{saving:?}"));
            let mut plain = saved_entry("pw", PASSWORD, 5, false, None);
            plain["rich"] = serde_json::json!({ "html": "pw.html" });
            write_history(&dir, &[plain]);
            fs::create_dir_all(dir.join("rich")).unwrap();
            fs::write(dir.join("rich/pw.html"), b"x").unwrap();
            let shared = Arc::new(Shared::default());
            shared.set_secret_settings(mode(PasswordMode::Skip));
            let pasteboard = FakePasteboard::new();
            let service = start_with(&pasteboard, &dir, &shared);
            wait_for(&service, |e| e.len() == 1);
            saving.apply(&dir, &shared);
            pasteboard.copy(formatted_copy(PASSWORD, PASSWORD));
            wait_for(&service, |e| e.is_empty());
            assert!(pasteboard.wait_poll(), "the copy handled");
            assert!(shared.held_password().is_some(), "{saving:?}");
            assert_eq!(all_files(&dir), [""; 0], "{saving:?}");
            shared.finish_never_save();
            assert_eq!(all_files(&dir), [""; 0], "{saving:?}: the hold ended");
        }
    }

    #[test]
    fn an_expired_password_takes_its_files_however_the_save_ends() {
        for saving in Saving::ALL {
            let dir = test_dir(&format!("svc-remove-expired-{saving:?}"));
            let mut likely = saved_entry("pw", PASSWORD, 5, false, Some("likely"));
            likely["rich"] = serde_json::json!({ "html": "pw.html" });
            write_history(&dir, &[likely]);
            fs::create_dir_all(dir.join("rich")).unwrap();
            fs::write(dir.join("rich/pw.html"), b"x").unwrap();
            let shared = expiring();
            let service = start_with(&FakePasteboard::new(), &dir, &shared);
            wait_for(&service, |e| e.len() == 1);
            saving.apply(&dir, &shared);
            let _ = shared.sweep_secrets(unix_now() + LIKELY_SECRET_LIFETIME_SECS);
            assert_eq!(service.entries(), []);
            assert_eq!(all_files(&dir), [""; 0], "{saving:?}");
        }
    }

    #[test]
    fn a_file_another_entry_uses_stays_until_that_entry_goes_too() {
        let image = |id: &str, file: &str, sha256: &str| {
            let mut entry = saved_entry(id, "", 1, false, None);
            entry["kind"] = serde_json::json!({ "type": "image", "file": file, "sha256": sha256,
                "width": 1, "height": 1 });
            entry
        };
        for saving in Saving::ALL {
            for (name, second, after_one) in [
                ("one-file", image("b", "a.png", "h2"), ["images/a.png"]),
                ("one-content", image("b", "b.png", "h1"), ["images/b.png"]),
            ] {
                for held in [false, true] {
                    let case = format!("{name}, saving {saving:?}, the other held: {held}");
                    let dir = test_dir(&format!("svc-shared-{name}-{saving:?}-{held}"));
                    let store = Store::new(dir.to_path_buf());
                    store.write_image("a.png", b"1").unwrap();
                    store.write_image("b.png", b"1").unwrap();
                    write_history(&dir, &[image("a", "a.png", "h1"), second.clone()]);
                    let shared = expiring();
                    let service = start_with(&FakePasteboard::new(), &dir, &shared);
                    wait_for(&service, |e| e.len() == 2);
                    saving.apply(&dir, &shared);
                    if held {
                        let _ = as_agent("claude", || service.delete("b"));
                    }
                    let _ = service.delete("a");
                    assert_eq!(all_files(&dir), after_one, "{case}");
                    if held {
                        shared.end_agent_delete();
                    } else {
                        let _ = service.delete("b");
                    }
                    assert_eq!(all_files(&dir), [""; 0], "{case}");
                }
            }
        }
    }

    #[test]
    fn while_saving_is_off_a_new_copy_leaves_no_file_behind() {
        let (dir, pasteboard, _shared, service) = removal_setup("svc-off-new", Saving::Off);
        let png = content::tests::png_header(2, 2);
        pasteboard.copy(content(PasteboardContent::Image(png)));
        let copied = wait_for(&service, |e| e.len() == 4)[0].clone();
        assert_eq!(all_files(&dir).len(), 4);
        assert!(service.delete(&copied.id).unwrap());
        assert_eq!(all_files(&dir).len(), 3, "deleted");

        for html in ["<b>one</b>", "<b>two</b>"] {
            pasteboard.copy(formatted_copy("mine", html));
            wait_for(&service, |e| {
                e.len() == 4 && service.rich_text(&e[0]).html.as_deref() == Some(html.as_bytes())
            });
            assert!(pasteboard.wait_poll(), "the copy handled");
            assert_eq!(all_files(&dir).len(), 5, "only the newest formatting");
        }
        drop(service);
        assert_eq!(all_files(&dir).len(), 3, "a copy never saved ends here");
        assert_unsaved_files(&dir, "the saved entries stay whole");
    }

    /// `history.json` can be neither read nor moved nor copied aside.
    #[cfg(unix)]
    #[test]
    fn beside_a_damaged_history_left_in_place_only_the_files_of_this_run_go() {
        use toolcrab_core::testing::set_mode;
        let dir = test_dir("svc-off-unreadable");
        let store = Store::new(dir.to_path_buf());
        store.write_image("lost.png", b"1").unwrap();
        fs::create_dir(dir.join("rich")).unwrap();
        fs::write(dir.join("history.json"), b"{ not json").unwrap();
        let shared = expiring();
        let pasteboard = FakePasteboard::new();
        set_mode(&dir, 0o500);
        let service = start_with(&pasteboard, &dir, &shared);
        assert!(wait_damage(&shared).is_some());
        for text in ["one", "two"] {
            pasteboard.copy(formatted_copy(text, text));
            wait_for(&service, |e| texts(e).contains(&text.to_string()));
            assert!(pasteboard.wait_poll(), "the copy handled");
        }
        assert_eq!(all_files(&dir).len(), 5);
        assert!(service.delete(&service.entries()[0].id).unwrap());
        assert_eq!(all_files(&dir).len(), 3, "deleted");
        assert!(shared.saving_off());
        drop(service);
        set_mode(&dir, 0o700);
        assert_eq!(all_files(&dir), ["images/lost.png"], "stopped");
        assert_eq!(
            fs::read(dir.join("history.json")).unwrap(),
            b"{ not json",
            "the damaged file stays"
        );
    }

    #[test]
    fn a_clear_takes_the_files_of_the_unread_entries_too() {
        let dir = test_dir("svc-clear-unread-files");
        let bad = serde_json::json!({ "id": "bad", "kind": { "type": "future", "f": "bad.png" } });
        write_unsaved_history(&dir, &[bad]);
        fs::write(dir.join("images/bad.png"), b"x").unwrap();
        let shared = expiring();
        let service = start_with(&FakePasteboard::new(), &dir, &shared);
        wait_for(&service, |e| e.len() == 3);
        assert!(service.delete("pic").unwrap());
        assert!(dir.join("images/bad.png").exists(), "a delete leaves it");
        service.set_pinned("old", true).unwrap();
        assert_eq!(service.clear(false).unwrap().removed, 1);
        assert_eq!(all_files(&dir), ["rich/old.html"]);
    }

    #[test]
    fn a_delete_or_clear_says_when_a_restart_may_undo_it() {
        use crate::commands::{self, CLEAR, DELETE};
        use serde_json::json;
        let entry = |id: &str| json!({ "entry": id });
        let deleted = |id: &str| json!({ "id": id, "deleted": true });
        let calls = [
            ("delete", DELETE, entry("old"), deleted("old"), true),
            ("a pinned one", DELETE, entry("pic"), deleted("pic"), true),
            ("clear", CLEAR, json!({}), json!({ "removed": 2 }), true),
            (
                "clear all",
                CLEAR,
                json!({ "all": true }),
                json!({ "removed": 3 }),
                true,
            ),
            ("nothing", CLEAR, json!({}), json!({ "removed": 0 }), false),
        ];
        for saving_off in [true, false] {
            for agent in [true, false] {
                for (name, command, args, answer, removes) in &calls {
                    let case = format!("{name}, saving off: {saving_off}, agent: {agent}");
                    let (_dir, pasteboard, shared, service) = unsaved_setup("svc-off-told");
                    shared.save_enabled.store(!saving_off, Ordering::SeqCst);
                    assert!(service.set_pinned("pic", true).unwrap());
                    if *name == "nothing" {
                        service.clear(false).unwrap();
                    }
                    let notices = notices_of(&shared);
                    let call = Command::new(command, args.clone());
                    let run = || commands::handle(&service, &pasteboard, &call).unwrap();
                    let told = if agent {
                        as_agent("claude", run)
                    } else {
                        run()
                    };

                    let mut expected = answer.clone();
                    if saving_off && *removes {
                        expected["written"] = json!(false);
                    }
                    if saving_off {
                        expected["damaged_files_left"] = json!(1);
                    }
                    assert_eq!(told, expected, "{case}");
                    let shown: Vec<Notice> = notices.try_iter().collect();
                    let expected = (saving_off && !agent).then(|| match removes {
                        true => removed_until_restart_notice(),
                        false => files_left_notice(1),
                    });
                    assert_eq!(shown, Vec::from_iter(expected), "{case}");
                }
            }
        }
    }

    #[test]
    fn saving_is_off_only_for_a_loaded_history_that_cannot_be_saved() {
        let shared = expiring();
        assert!(!shared.saving_off(), "not started");
        let (_dir, _pasteboard, shared, service) = unsaved_setup("svc-off-when");
        assert!(shared.saving_off());
        shared.save_enabled.store(true, Ordering::SeqCst);
        assert!(!shared.saving_off(), "saved as usual");
        shared.save_enabled.store(false, Ordering::SeqCst);
        drop(service);
        assert!(!shared.saving_off(), "stopped");
    }

    #[cfg(unix)]
    #[test]
    fn a_damaged_history_with_no_room_for_a_copy_loses_no_kept_entry() {
        use toolcrab_core::testing::set_mode;
        let dir = test_dir("svc-off-damaged");
        write_unsaved_history(&dir, &[7.into()]);
        let index = fs::read(dir.join("history.json")).unwrap();
        let older = dir.join("history.json.unread.1");
        fs::write(&older, br#"{"version":1,"entries":[8]}"#).unwrap();
        let shared = expiring();
        set_mode(&dir, 0o500);
        let service = start_with(&FakePasteboard::new(), &dir, &shared);
        let damage = wait_damage(&shared);
        assert_eq!(
            damage,
            Some(LoadDamage {
                dropped: Some(1),
                kept: dir.join("history.json"),
            })
        );

        assert!(service.delete("old").unwrap());
        assert!(shared.saving_off());
        assert_eq!(all_files(&dir), ["images/pic.png", "rich/new.html"]);
        assert_eq!(service.clear(true).unwrap().removed, 2);
        assert_eq!(all_files(&dir), [""; 0]);
        assert!(older.exists(), "nothing was saved, the kept entries stay");
        assert_eq!(service.clear(true).unwrap().removed, 0);
        assert!(older.exists(), "also when nothing is listed");
        assert_eq!(shared.load_damage(), damage, "with the notice");
        assert_eq!(fs::read(dir.join("history.json")).unwrap(), index);
        set_mode(&dir, 0o700);
    }

    /// A service on `dir`, whose folder cannot be written, so what its damaged `history.json` holds
    /// can be put nowhere: saving is off until the folder's mode is 0o700 again.
    #[cfg(unix)]
    fn start_stuck(
        dir: &std::path::Path,
        shared: &Arc<Shared>,
    ) -> (FakePasteboard, ClipboardService) {
        for sub in ["images", "rich"] {
            fs::create_dir_all(dir.join(sub)).unwrap();
        }
        toolcrab_core::testing::set_mode(dir, 0o500);
        let pasteboard = FakePasteboard::new();
        let service = start_with(&pasteboard, dir, shared);
        let deadline = Instant::now() + PATIENCE;
        while !shared.saving_off() {
            assert!(Instant::now() < deadline, "saving is not off");
            thread::sleep(POLL);
        }
        (pasteboard, service)
    }

    /// The unread copy that holds the one entry `7`.
    #[cfg(unix)]
    fn assert_unread_seven(dir: &std::path::Path, case: &str) {
        let kept: serde_json::Value =
            serde_json::from_slice(&fs::read(dir.join("history.json.unread")).unwrap()).unwrap();
        let expected = serde_json::json!({ "version": 1, "entries": [7] });
        assert_eq!(kept, expected, "{case}: kept aside");
    }

    /// The next start on `dir` loads whole and lists the texts `left`.
    #[cfg(unix)]
    fn assert_next_start(dir: &std::path::Path, left: &[&str], case: &str) {
        let (fake, shared) = (FakePasteboard::new(), Arc::new(Shared::default()));
        shared.set_secret_settings(mode(PasswordMode::Off));
        let next = start_with(&fake, dir, &shared);
        assert!(fake.wait_poll(), "{case}: loaded");
        assert_eq!(texts(&next.entries()), left, "{case}: the next start");
        assert_eq!(shared.load_damage(), None, "{case}: the next start");
    }

    #[cfg(unix)]
    #[test]
    fn a_removal_while_saving_is_off_turns_it_on_and_is_on_disk() {
        use toolcrab_core::testing::set_mode;
        type Remove = fn(&FakePasteboard, &Arc<Shared>, &ClipboardService);
        let removals: [(&str, &[&str], Remove); 7] = [
            ("delete", &["mine", PASSWORD], |_, _, service| {
                assert!(service.delete("secret").unwrap());
            }),
            ("clear-beside-a-pin", &["mine"], |_, _, service| {
                service.set_pinned("mine", true).unwrap();
                assert_eq!(service.clear(false).unwrap().removed, 2);
            }),
            ("clear-all", &[], |_, _, service| {
                assert_eq!(service.clear(true).unwrap().removed, 3);
            }),
            ("agent", &["mine", PASSWORD], |_, shared, service| {
                assert!(as_agent("claude", || service.delete("secret")).unwrap());
                shared.end_agent_delete();
            }),
            ("rule", &["mine", PASSWORD], |_, shared, _| {
                assert!(shared.never_save("secret").unwrap().is_some());
            }),
            ("expired", &["mine", "secret"], |_, shared, _| {
                shared
                    .sweep_secrets(unix_now() + LIKELY_SECRET_LIFETIME_SECS)
                    .unwrap();
            }),
            (
                "held-back",
                &["mine", "secret"],
                |pasteboard, shared, service| {
                    shared.set_secret_settings(mode(PasswordMode::Skip));
                    assert!(lock(&shared.history).take("pw").is_some());
                    let plain = Entry {
                        secret: None,
                        ..history::tests::text("pw", PASSWORD)
                    };
                    lock(&shared.history).add(plain);
                    pasteboard.copy_text(PASSWORD);
                    wait_for(service, |e| e.len() == 2);
                    assert!(pasteboard.wait_poll(), "the copy handled");
                },
            ),
        ];
        for (name, left, remove) in removals {
            let dir = test_dir(&format!("svc-back-{name}"));
            let mut secret = saved_entry("secret", "secret", 2, false, None);
            secret["source_app"] = "com.x".into();
            let entries = [
                saved_entry("mine", "mine", 1, false, None),
                secret,
                saved_entry("pw", PASSWORD, 5, false, Some("likely")),
                7.into(),
            ];
            write_history(&dir, &entries);
            let shared = expiring();
            let (pasteboard, service) = start_stuck(&dir, &shared);
            set_mode(&dir, 0o700);
            remove(&pasteboard, &shared, &service);

            assert!(!shared.saving_off(), "{name}: saving is on again");
            let mut saved = saved_texts(&dir);
            saved.sort();
            let mut expected = left.to_vec();
            expected.sort();
            assert_eq!(saved, expected, "{name}: on disk");
            let kept = dir.join("history.json.unread");
            if name.starts_with("clear") {
                assert!(!kept.exists(), "{name}: a clear takes the unread ones");
                assert_eq!(shared.load_damage(), None, "{name}");
            } else {
                assert_unread_seven(&dir, name);
                let damage = LoadDamage {
                    dropped: Some(1),
                    kept,
                };
                assert_eq!(shared.load_damage(), Some(damage), "{name}: and named");
            }
            drop(service);
            let texts = saved_texts(&dir);
            assert_next_start(
                &dir,
                &Vec::from_iter(texts.iter().map(String::as_str)),
                name,
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_delete_or_clear_that_turned_saving_on_answers_the_plain_deleted() {
        use crate::commands::{self, CLEAR, DELETE};
        use serde_json::json;
        use toolcrab_core::testing::set_mode;
        for agent in [false, true] {
            for (command, args, answer) in [
                (
                    DELETE,
                    json!({ "entry": "a" }),
                    json!({ "id": "a", "deleted": true }),
                ),
                (CLEAR, json!({}), json!({ "removed": 2 })),
            ] {
                for back in [false, true] {
                    let case = format!("{command}, agent: {agent}, writable again: {back}");
                    let dir = test_dir("svc-back-told");
                    let entry = |id: &str| saved_entry(id, id, 1, false, None);
                    write_history(&dir, &[entry("a"), entry("b"), 7.into()]);
                    let shared = expiring();
                    let (pasteboard, service) = start_stuck(&dir, &shared);
                    let notices = notices_of(&shared);
                    if back {
                        set_mode(&dir, 0o700);
                    }
                    let call = Command::new(command, args.clone());
                    let run = || commands::handle(&service, &pasteboard, &call).unwrap();
                    let told = match agent {
                        true => as_agent("claude", run),
                        false => run(),
                    };
                    set_mode(&dir, 0o700);
                    let mut expected = answer.clone();
                    if !back {
                        expected["written"] = json!(false);
                    }
                    if back && !agent && command == CLEAR {
                        expected["damaged_files_deleted"] = json!(1);
                    } else {
                        expected["damaged_files_left"] = json!(1);
                    }
                    assert_eq!(told, expected, "{case}");
                    let warned = notices.try_iter().count();
                    assert_eq!(warned, usize::from(!back && !agent), "{case}");
                }
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn removals_that_could_not_be_saved_are_all_on_disk_once_one_can() {
        use toolcrab_core::testing::set_mode;
        let dir = test_dir("svc-back-later");
        let entry = |id: &str| saved_entry(id, id, 1, false, None);
        write_history(
            &dir,
            &[entry("a"), entry("b"), entry("c"), entry("d"), 7.into()],
        );
        let index = fs::read(dir.join("history.json")).unwrap();
        let shared = expiring();
        let (pasteboard, service) = start_stuck(&dir, &shared);
        let damage = shared.load_damage();
        for id in ["a", "b"] {
            assert!(service.delete(id).unwrap());
            assert!(shared.saving_off(), "{id}: still off");
            assert_eq!(shared.load_damage(), damage, "{id}");
            assert_eq!(fs::read(dir.join("history.json")).unwrap(), index, "{id}");
        }
        pasteboard.copy_text("new");
        wait_for(&service, |e| e.len() == 3);
        assert!(pasteboard.wait_poll(), "the copy handled");
        assert!(shared.saving_off());

        set_mode(&dir, 0o700);
        assert!(service.delete("c").unwrap());
        assert_eq!(saved_texts(&dir), ["new", "d"]);
        assert!(service.delete("d").unwrap());
        assert_eq!(saved_texts(&dir), ["new"], "saved as usual from here");
        assert_unread_seven(&dir, "two removals");
        assert!(!dir.join("history.json.unread.1").exists(), "kept once");
        drop(service);
        assert_next_start(&dir, &["new"], "later");
    }

    #[cfg(unix)]
    #[test]
    fn an_undo_that_ends_after_the_folder_came_back_saves_the_removal() {
        use toolcrab_core::testing::set_mode;
        type End = fn(&Shared);
        let ends: [(&str, End); 3] = [
            ("undo over", |shared| shared.end_agent_delete()),
            ("window over", |shared| {
                shared.end_expired_agent_hold(Instant::now() + AGENT_UNDO_WINDOW * 2);
            }),
            ("password expired", |shared| {
                shared
                    .sweep_secrets(unix_now() + LIKELY_SECRET_LIFETIME_SECS)
                    .unwrap();
            }),
        ];
        for (name, end) in ends {
            let dir = test_dir("svc-back-hold");
            let pw = saved_entry("pw", PASSWORD, 5, false, Some("likely"));
            write_history(&dir, &[pw, saved_entry("b", "b", 1, false, None), 7.into()]);
            let shared = expiring();
            let (_pasteboard, service) = start_stuck(&dir, &shared);
            assert!(as_agent("claude", || service.delete("pw")).unwrap());
            assert!(shared.saving_off(), "{name}");
            set_mode(&dir, 0o700);
            let changes = Arc::new(AtomicBool::new(false));
            let changed = changes.clone();
            shared.set_on_change(Arc::new(move || changed.store(true, Ordering::SeqCst)));
            end(&shared);
            assert!(!shared.saving_off(), "{name}");
            assert!(changes.load(Ordering::SeqCst), "{name}: the window is told");
            assert_eq!(saved_texts(&dir), ["b"], "{name}");
            assert_unread_seven(&dir, name);
        }
    }

    #[cfg(unix)]
    #[test]
    fn an_undo_after_a_removal_that_turned_saving_on_is_on_disk_again() {
        use toolcrab_core::testing::set_mode;
        type Change = fn(&Shared, &ClipboardService);
        let changes: [(&str, Change, Change); 2] = [
            (
                "agent",
                |_, service| {
                    as_agent("claude", || service.delete("old")).unwrap();
                },
                |shared, _| assert_eq!(shared.undo_agent_delete().unwrap(), 1),
            ),
            (
                "rule",
                |shared, _| {
                    shared.never_save("old").unwrap();
                },
                |shared, _| assert!(shared.undo_never_save().unwrap()),
            ),
        ];
        for (name, remove, undo) in changes {
            let dir = test_dir("svc-back-undo");
            write_unsaved_history(&dir, &[7.into()]);
            let shared = expiring();
            let (_pasteboard, service) = start_stuck(&dir, &shared);
            let before = service.entries();
            set_mode(&dir, 0o700);
            remove(&shared, &service);
            assert_eq!(
                saved_files(&dir),
                ["new.html", "pic.png"],
                "{name}: removed"
            );
            undo(&shared, &service);
            assert_eq!(service.entries(), before, "{name}");
            assert_eq!(
                saved_files(&dir),
                ["new.html", "pic.png", "old.html"],
                "{name}"
            );
            assert_unsaved_files(&dir, name);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_whole_damaged_history_is_moved_aside_by_the_next_change_that_can() {
        use toolcrab_core::testing::set_mode;
        type Change = fn(&FakePasteboard, &ClipboardService);
        let changes: [(&str, &[&str], Change); 3] = [
            ("delete", &["two"], |_, service| {
                let one = service.entries()[1].id.clone();
                assert!(service.delete(&one).unwrap());
            }),
            ("clear", &[], |_, service| {
                assert_eq!(service.clear(false).unwrap().removed, 2);
            }),
            ("copy", &["three", "two", "one"], |pasteboard, service| {
                pasteboard.copy_text("three");
                wait_for(service, |e| e.len() == 3);
                assert!(pasteboard.wait_poll(), "the copy handled");
            }),
        ];
        for (name, left, change) in changes {
            for content in [
                &b"{ \"one\" not json"[..],
                br#"{"version":99,"entries":[]}"#,
            ] {
                let dir = test_dir("svc-back-whole");
                fs::write(dir.join("history.json"), content).unwrap();
                let shared = expiring();
                let (pasteboard, service) = start_stuck(&dir, &shared);
                for (count, text) in ["one", "two"].into_iter().enumerate() {
                    pasteboard.copy_text(text);
                    wait_for(&service, |e| e.len() == count + 1);
                    assert!(pasteboard.wait_poll(), "the copy handled");
                }
                assert!(shared.saving_off(), "{name}");
                set_mode(&dir, 0o700);
                change(&pasteboard, &service);
                assert!(!shared.saving_off(), "{name}");
                let kept = dir.join("history.json.broken");
                if name == "clear" {
                    assert!(!kept.exists(), "a clear takes it");
                    assert_eq!(shared.load_damage(), None);
                } else {
                    assert_eq!(fs::read(&kept).unwrap(), content, "{name}: as it was");
                    let damage = LoadDamage {
                        dropped: None,
                        kept,
                    };
                    assert_eq!(shared.load_damage(), Some(damage), "{name}");
                }
                assert_eq!(saved_texts(&dir), left, "{name}");
                drop(service);
                assert_next_start(&dir, left, name);
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_clear_with_nothing_listed_takes_the_unread_entries_left_in_the_history_file() {
        use toolcrab_core::testing::set_mode;
        let dir = test_dir("svc-back-clear-unread");
        write_history(&dir, &[7.into()]);
        let shared = expiring();
        let (_pasteboard, service) = start_stuck(&dir, &shared);
        assert_eq!(service.clear(false).unwrap().removed, 0);
        assert!(shared.saving_off() && shared.load_damage().is_some());
        set_mode(&dir, 0o700);
        assert_eq!(service.clear(false).unwrap().removed, 0);
        assert_eq!(shared.load_damage(), None);
        assert_eq!(saved_texts(&dir), [""; 0]);
        assert!(!dir.join("history.json.unread").exists());
    }

    /// The folder could not even be opened at the start, and the history in it is whole.
    #[cfg(unix)]
    #[test]
    fn a_history_that_can_be_read_again_is_neither_saved_over_nor_moved() {
        use toolcrab_core::testing::set_mode;
        let dir = test_dir("svc-back-readable");
        write_history(&dir, &[saved_entry("a", "a", 1, false, None)]);
        let index = fs::read(dir.join("history.json")).unwrap();
        let shared = expiring();
        let pasteboard = FakePasteboard::new();
        set_mode(&dir, 0o000);
        let service = start_with(&pasteboard, &dir, &shared);
        let damage = wait_damage(&shared);
        set_mode(&dir, 0o700);
        for text in ["one", "two"] {
            pasteboard.copy_text(text);
            wait_for(&service, |e| texts(e).contains(&text.to_string()));
            assert!(pasteboard.wait_poll(), "the copy handled");
        }
        assert!(service.delete(&service.entries()[0].id).unwrap());
        assert!(shared.saving_off(), "so the answer says it");
        assert_eq!(shared.load_damage(), damage);
        assert_eq!(fs::read(dir.join("history.json")).unwrap(), index);
        assert!(!dir.join("history.json.broken").exists());
        drop(service);
        assert_next_start(&dir, &["a"], "readable");
    }

    type Later = fn(&FakePasteboard, &Arc<Shared>, ClipboardService) -> Option<ClipboardService>;

    /// Every chance after a failed save to save again; `None` once the service stopped.
    const LATER: [(&str, Later); 4] = [
        ("an undo ends", |_, shared, service| {
            shared.end_agent_delete();
            Some(service)
        }),
        ("a rule's undo ends", |_, shared, service| {
            shared.finish_never_save();
            Some(service)
        }),
        ("the next retry", |pasteboard, shared, service| {
            *lock(&shared.held_time) = Some(Instant::now() + SAVE_RETRY * 2);
            assert!(pasteboard.wait_poll(), "polled");
            assert!(pasteboard.wait_poll(), "and again");
            Some(service)
        }),
        ("the stop", |_, _, service| {
            drop(service);
            None
        }),
    ];

    /// A service that lists `a`, `b` and `c` (from `com.x`), after a removal of `c` whose save
    /// failed. The agent and the rule hold what they took; a delete holds nothing.
    fn owed_setup(
        name: &str,
        by: &str,
    ) -> (
        toolcrab_core::testing::TempDir,
        FakePasteboard,
        Arc<Shared>,
        ClipboardService,
    ) {
        let dir = test_dir(name);
        let mut c = saved_entry("c", "c", 3, false, None);
        c["source_app"] = "com.x".into();
        let entry = |id: &str| saved_entry(id, id, 1, false, None);
        write_history(&dir, &[entry("a"), entry("b"), c]);
        let (pasteboard, shared) = (FakePasteboard::new(), expiring());
        let service = start_with(&pasteboard, &dir, &shared);
        wait_for(&service, |e| e.len() == 3);
        assert!(!shared.save_owed(), "loaded whole");
        if by == "rule" {
            assert!(shared.never_save("c").unwrap().is_some());
            assert!(as_agent("claude", || service.delete("b")).unwrap());
        }
        block_saves(&dir);
        match by {
            "agent" => assert!(as_agent("claude", || service.delete("c")).is_err()),
            "user" => assert!(service.delete("c").is_err()),
            _ => assert!(service.delete("a").is_err()),
        }
        assert!(shared.save_owed());
        (dir, pasteboard, shared, service)
    }

    #[test]
    fn a_removal_whose_save_failed_is_saved_at_the_next_chance() {
        for (by, chances, left) in [
            ("agent", &[0, 2, 3][..], &["a", "b"][..]),
            ("user", &[2, 3], &["a", "b"]),
            ("rule", &[0, 1, 2, 3], &[]),
        ] {
            for (chance, later) in chances.iter().map(|index| LATER[*index]) {
                let case = format!("{by}, {chance}");
                let (dir, pasteboard, shared, service) = owed_setup("svc-owed-saved", by);
                unblock_saves(&dir);
                let service = later(&pasteboard, &shared, service);
                assert_eq!(saved_texts(&dir), left, "{case}: on disk");
                assert!(!shared.save_owed(), "{case}");
                drop(service);
                let next = start(&FakePasteboard::new(), &dir);
                if !left.is_empty() {
                    wait_for(&next, |e| !e.is_empty());
                }
                assert_eq!(texts(&next.entries()), left, "{case}: the next start");
            }
        }
    }

    #[test]
    fn a_save_that_fails_again_stays_owed_and_changes_nothing() {
        for (chance, later) in LATER {
            let (dir, pasteboard, shared, service) = owed_setup("svc-owed-again", "agent");
            let index = fs::read(dir.join("history.json")).unwrap();
            let service = later(&pasteboard, &shared, service);
            assert_eq!(
                fs::read(dir.join("history.json")).unwrap(),
                index,
                "{chance}"
            );
            let Some(service) = service else {
                continue;
            };
            assert!(shared.save_owed(), "{chance}");
            assert!(!shared.saving_off(), "{chance}");
            assert_eq!(texts(&service.entries()), ["a", "b"], "{chance}");
            assert!(service.delete("b").is_err(), "{chance}: still told");
        }
    }

    #[test]
    fn nothing_is_written_again_while_no_save_is_owed() {
        for (chance, later) in LATER {
            let dir = test_dir("svc-not-owed");
            let entry = |id: &str| saved_entry(id, id, 1, false, None);
            write_history(&dir, &[entry("a"), entry("b")]);
            let (pasteboard, shared) = (FakePasteboard::new(), expiring());
            let service = start_with(&pasteboard, &dir, &shared);
            wait_for(&service, |e| e.len() == 2);
            assert!(as_agent("claude", || service.delete("b")).unwrap());
            fs::write(dir.join("history.json"), b"as it was").unwrap();
            let service = later(&pasteboard, &shared, service);
            assert_eq!(
                fs::read(dir.join("history.json")).unwrap(),
                b"as it was",
                "{chance}"
            );
            drop(service);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_stop_after_the_folder_came_back_saves_what_saving_off_held_up() {
        let dir = test_dir("svc-owed-off");
        let entry = |id: &str| saved_entry(id, id, 1, false, None);
        write_history(&dir, &[entry("a"), entry("b"), 7.into()]);
        let shared = expiring();
        let (_pasteboard, service) = start_stuck(&dir, &shared);
        assert!(service.delete("a").unwrap());
        assert!(shared.saving_off() && shared.save_owed());
        toolcrab_core::testing::set_mode(&dir, 0o700);
        drop(service);
        assert_eq!(saved_texts(&dir), ["b"]);
        assert_unread_seven(&dir, "stopped");
        assert_next_start(&dir, &["b"], "stopped");
    }

    #[test]
    fn an_answer_counts_the_damaged_files_that_went_and_that_are_left() {
        use crate::commands::{self, CLEAR, DELETE};
        use serde_json::json;
        for (names, link) in [
            (&[][..], false),
            (&["broken"][..], false),
            (&["broken", "broken.1", "unread"], false),
            (&["unread"], true),
        ] {
            if link && !cfg!(unix) {
                continue;
            }
            let dir = test_dir("svc-damaged-answers");
            let entry = |id: &str| saved_entry(id, id, 1, false, None);
            write_history(&dir, &[entry("a"), entry("b"), entry("c")]);
            for name in names {
                fs::write(dir.join(format!("history.json.{name}")), b"{ not json").unwrap();
            }
            let mine = dir.join("history.json.broken.txt");
            fs::write(&mine, b"mine").unwrap();
            #[cfg(unix)]
            if link {
                std::os::unix::fs::symlink(&mine, dir.join("history.json.broken")).unwrap();
            }
            let (pasteboard, shared) = (FakePasteboard::new(), expiring());
            let service = start_with(&pasteboard, &dir, &shared);
            wait_for(&service, |e| e.len() == 3);
            let case = format!("{names:?}, link: {link}");
            assert_eq!(shared.damaged_files(), names.len(), "{case}");
            let notices = notices_of(&shared);
            let run = |command: &str, args: serde_json::Value| {
                let call = Command::new(command, args);
                commands::handle(&service, &pasteboard, &call).unwrap()
            };
            let there = names.len() + usize::from(link);
            let with = |mut answer: serde_json::Value, deleted: usize, left: usize| {
                for (key, count) in [
                    ("damaged_files_deleted", deleted),
                    ("damaged_files_left", left),
                ] {
                    if count > 0 {
                        answer[key] = json!(count);
                    }
                }
                answer
            };
            assert_eq!(
                run(DELETE, json!({ "entry": "a" })),
                with(json!({ "id": "a", "deleted": true }), 0, there),
                "{case}: one entry deleted"
            );
            assert_eq!(
                as_agent("claude", || run(CLEAR, json!({}))),
                with(json!({ "removed": 2 }), 0, there),
                "{case}: an agent's clear"
            );
            assert_eq!(service.shared.damaged_files(), names.len(), "{case}");
            assert_eq!(notices.try_iter().count(), 0, "{case}");
            assert_eq!(
                run(CLEAR, json!({})),
                with(json!({ "removed": 0 }), names.len(), usize::from(link)),
                "{case}: the user's clear"
            );
            assert_eq!(shared.damaged_files(), 0, "{case}");
            let shown: Vec<Notice> = notices.try_iter().collect();
            let expected = link.then(|| files_left_notice(1));
            assert_eq!(shown, Vec::from_iter(expected), "{case}");
            assert_eq!(fs::read(&mine).unwrap(), b"mine", "{case}: a user's file");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_clear_in_a_read_only_folder_fails_and_leaves_the_damaged_files() {
        use crate::commands::{self, CLEAR};
        use toolcrab_core::testing::set_mode;
        let dir = test_dir("svc-damaged-read-only");
        write_history(&dir, &[saved_entry("a", "a", 1, false, None)]);
        let broken = dir.join("history.json.broken");
        fs::write(&broken, b"{ not json").unwrap();
        let (pasteboard, shared) = (FakePasteboard::new(), expiring());
        let service = start_with(&pasteboard, &dir, &shared);
        wait_for(&service, |e| e.len() == 1);
        let clear = || {
            let call = Command::new(CLEAR, serde_json::json!({}));
            commands::handle(&service, &pasteboard, &call)
        };
        set_mode(&dir, 0o500);
        let failed = [clear(), clear()];
        set_mode(&dir, 0o700);
        for (failed, when) in failed.into_iter().zip(["an entry", "nothing listed"]) {
            let error = format!("{:#}", failed.unwrap_err());
            assert!(error.contains("history.json"), "{when}: {error}");
        }
        assert!(broken.exists());
        assert_eq!(shared.damaged_files(), 1, "so the window still names it");
        let expected = serde_json::json!({ "removed": 0, "damaged_files_deleted": 1 });
        assert_eq!(clear().unwrap(), expected);
        assert!(!broken.exists());
        assert_eq!(saved_texts(&dir), [""; 0]);
    }

    #[test]
    fn a_clear_begun_before_saving_came_on_deletes_the_unread_copies_once_it_saved() {
        let dir = test_dir("svc-clear-while-loading");
        write_unsaved_history(&dir, &[]);
        let shared = Arc::new(Shared::default());
        let service = start_with(&FakePasteboard::new(), &dir, &shared);
        wait_for(&service, |e| e.len() == 3);
        let unread = dir.join("history.json.unread");
        fs::write(&unread, br#"{"version":1,"entries":[7]}"#).unwrap();
        shared.save_enabled.store(false, Ordering::SeqCst);
        thread::scope(|scope| {
            let before_the_save = lock(&shared.superseded);
            let clear = scope.spawn(|| service.clear(true).unwrap().removed);
            let deadline = Instant::now() + PATIENCE;
            while !matches!(shared.history.try_lock(), Err(TryLockError::WouldBlock)) {
                assert!(Instant::now() < deadline, "the clear never began");
                thread::yield_now();
            }
            shared.save_enabled.store(true, Ordering::SeqCst);
            drop(before_the_save);
            assert_eq!(clear.join().unwrap(), 3);
        });
        assert!(saved_files(&dir).is_empty(), "the cleared history is saved");
        assert!(!unread.exists(), "so the unread copy goes");
    }

    #[test]
    fn at_the_limit_nothing_goes_and_one_over_deletes_the_oldest_files_after_the_save() {
        let (dir, pasteboard, _shared, service) = full_history("svc-evict-saved");
        assert!(
            rich_files(&dir, 1..=MAX_UNPINNED)
                .into_iter()
                .all(|kept| kept)
        );
        copy_from(&service, &pasteboard, "n1", None);
        assert!(pasteboard.wait_poll(), "the copy handled");
        assert!(rich_files(&dir, 1..=49).into_iter().all(|kept| kept));
        assert_eq!(rich_files(&dir, [50]), [false]);
        assert!(!saved_files(&dir).contains(&"u50.html".to_string()));
    }

    #[test]
    fn an_eviction_whose_save_fails_deletes_nothing_until_a_save_succeeds() {
        let (dir, pasteboard, _shared, service) = full_history("svc-evict-unsaved");
        block_saves(&dir);
        copy_from(&service, &pasteboard, "n1", None);
        assert!(pasteboard.wait_poll(), "the copy handled");
        assert_eq!(
            service.entries().len(),
            MAX_UNPINNED,
            "the live history moved on"
        );
        assert!(
            rich_files(&dir, 1..=MAX_UNPINNED)
                .into_iter()
                .all(|kept| kept)
        );
        assert_eq!(saved_texts(&dir).last().map(String::as_str), Some("u50"));
        assert!(saved_files(&dir).contains(&"u50.html".to_string()));

        unblock_saves(&dir);
        copy_from(&service, &pasteboard, "n2", None);
        assert!(pasteboard.wait_poll(), "the copy handled");
        assert!(rich_files(&dir, 1..=48).into_iter().all(|kept| kept));
        assert_eq!(rich_files(&dir, 49..=50), [false, false]);
        assert_eq!(saved_texts(&dir)[..2], ["n2", "n1"]);
    }

    fn formatted_copy(text: &str, html: &str) -> PasteboardRead {
        PasteboardRead::Content {
            content: PasteboardContent::Text(text.into()),
            source_app: None,
            rich: RichText {
                rtf: Some(format!("{{\\rtf1 {html}}}").into_bytes()),
                html: Some(html.as_bytes().to_vec()),
            },
        }
    }

    #[test]
    fn replaced_formatting_whose_save_fails_stays_until_a_save_succeeds() {
        let dir = test_dir("svc-rich-unsaved");
        let pasteboard = FakePasteboard::new();
        let service = start(&pasteboard, &dir);
        pasteboard.copy(formatted_copy("same", "<b>one</b>"));
        let old = wait_for(&service, |e| e.len() == 1 && e[0].has_rich())[0].owned_files();
        assert_eq!(old.len(), 2);
        assert!(pasteboard.wait_poll(), "the copy handled");

        block_saves(&dir);
        pasteboard.copy(formatted_copy("same", "<b>two</b>"));
        let new = wait_for(&service, |e| e[0].owned_files() != old)[0].owned_files();
        assert!(pasteboard.wait_poll(), "the copy handled");
        let rich = dir.join("rich");
        assert!(old.iter().chain(&new).all(|name| rich.join(name).exists()));
        assert_eq!(
            saved_files(&dir),
            old,
            "the index on disk still names the old files"
        );

        unblock_saves(&dir);
        copy_from(&service, &pasteboard, "other", None);
        assert!(pasteboard.wait_poll(), "the copy handled");
        assert!(old.iter().all(|name| !rich.join(name).exists()));
        assert!(new.iter().all(|name| rich.join(name).exists()));
        assert_eq!(saved_files(&dir), new);
    }

    #[test]
    fn a_repeated_image_whose_save_fails_keeps_the_saved_file() {
        let dir = test_dir("svc-image-unsaved");
        let pasteboard = FakePasteboard::new();
        let service = start(&pasteboard, &dir);
        let png = content::tests::png_header(2, 2);
        pasteboard.copy(content(PasteboardContent::Image(png.clone())));
        wait_for(&service, |e| e.len() == 1);
        copy_from(&service, &pasteboard, "between", None);
        assert!(pasteboard.wait_poll(), "the copy handled");
        let saved = saved_files(&dir);
        assert_eq!(saved.len(), 1);

        block_saves(&dir);
        pasteboard.copy(content(PasteboardContent::Image(png)));
        wait_for(&service, |e| matches!(e[0].kind, EntryKind::Image { .. }));
        assert!(pasteboard.wait_poll(), "the copy handled");
        assert!(dir.join("images").join(&saved[0]).exists());
        assert_eq!(saved_files(&dir), saved);

        unblock_saves(&dir);
        copy_from(&service, &pasteboard, "after", None);
        assert!(pasteboard.wait_poll(), "the copy handled");
        assert_eq!(files_in(&dir, "images"), 1, "the new copy's file went");
        assert!(dir.join("images").join(&saved[0]).exists());
        assert_eq!(saved_files(&dir), saved);
    }

    #[test]
    fn files_a_crash_left_after_the_save_go_at_the_next_start() {
        for orphans in [0, 1, 5] {
            let dir = test_dir(&format!("svc-crash-leftovers-{orphans}"));
            fs::create_dir_all(dir.join("rich")).unwrap();
            fs::create_dir_all(dir.join("images")).unwrap();
            let mut pinned = saved_entry("p", "p", 10, true, None);
            pinned["rich"] = serde_json::json!({ "html": "p.html" });
            let mut kept = saved_entry("k", "k", 1, false, None);
            kept["rich"] = serde_json::json!({ "rtf": "k.rtf" });
            write_history(&dir, &[kept, pinned]);
            for name in ["p.html", "k.rtf", "notes.txt", "notes.txt.tmp", "x.png.tmp"] {
                fs::write(dir.join("rich").join(name), b"x").unwrap();
            }
            for name in ["readme", "x.rtf.tmp", ".tmp"] {
                fs::write(dir.join("images").join(name), b"x").unwrap();
            }
            for i in 0..orphans {
                for name in [format!("gone{i}.html"), format!("gone{i}.rtf.toolcrab-tmp")] {
                    fs::write(dir.join("rich").join(name), b"x").unwrap();
                }
                fs::write(dir.join("rich").join(format!("gone{i}.html.tmp")), b"x").unwrap();
                for name in [format!("gone{i}.png"), format!("gone{i}.png.toolcrab-tmp")] {
                    fs::write(dir.join("images").join(name), b"x").unwrap();
                }
            }
            let pasteboard = FakePasteboard::new();
            let service = start(&pasteboard, &dir);
            wait_for(&service, |e| e.len() == 2);
            assert!(pasteboard.wait_poll(), "{orphans}: loaded");
            let names = |sub: &str| {
                let mut names: Vec<String> = fs::read_dir(dir.join(sub))
                    .unwrap()
                    .map(|f| f.unwrap().file_name().into_string().unwrap())
                    .collect();
                names.sort();
                names
            };
            assert_eq!(
                names("rich"),
                ["k.rtf", "notes.txt", "notes.txt.tmp", "p.html", "x.png.tmp"],
                "{orphans}"
            );
            assert_eq!(
                names("images"),
                [".tmp", "readme", "x.rtf.tmp"],
                "{orphans}"
            );
        }
    }

    #[test]
    fn an_expired_likely_password_goes_from_an_agent_hold_too() {
        for with_plain in [true, false] {
            let dir = test_dir(&format!("svc-agent-secret-{with_plain}"));
            let created = unix_now() - (LIKELY_SECRET_LIFETIME_SECS - 60);
            let mut likely = saved_entry("likely", "Xk9mP2vL5qWz", 0, false, Some("likely"));
            likely["created_at"] = created.into();
            likely["rich"] = serde_json::json!({ "html": "likely.html" });
            fs::create_dir_all(dir.join("rich")).unwrap();
            fs::write(dir.join("rich").join("likely.html"), b"<b>x</b>").unwrap();
            write_history(
                &dir,
                &[likely, saved_entry("plain", "plain", 30, false, None)],
            );
            let shared = expiring();
            let service = start_with(&FakePasteboard::new(), &dir, &shared);
            wait_for(&service, |e| e.len() == 2);
            as_agent("claude", || service.delete("likely")).unwrap();
            if with_plain {
                as_agent("claude", || service.delete("plain")).unwrap();
            }
            let count = if with_plain { 2 } else { 1 };
            shared
                .sweep_secrets(created + LIKELY_SECRET_LIFETIME_SECS - 1)
                .unwrap();
            assert_eq!(held(&shared), Some(("claude".into(), count)));
            shared
                .sweep_secrets(created + LIKELY_SECRET_LIFETIME_SECS)
                .unwrap();
            assert_eq!(files_in(&dir, "rich"), 0, "its files went");
            if with_plain {
                assert_eq!(held(&shared), Some(("claude".into(), 1)));
                assert_eq!(shared.undo_agent_delete().unwrap(), 1);
                assert_eq!(texts(&service.entries()), ["plain"]);
            } else {
                assert_eq!(held(&shared), None, "an empty hold ends");
                assert_eq!(texts(&service.entries()), ["plain"]);
            }
        }
    }

    #[test]
    fn stop_is_prompt_even_with_a_long_poll_interval() {
        let dir = test_dir("svc-stop");
        let service = ClipboardService::start(
            Box::new(FakePasteboard::new()),
            dir.to_path_buf(),
            Duration::from_secs(60),
            Arc::default(),
            excluded,
        );
        let started = Instant::now();
        drop(service);
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "{:?}",
            started.elapsed()
        );
    }

    /// A generated-looking password (no symbols, 16 characters).
    const PASSWORD: &str = "vQ8nRt2LmX4pK7sB";

    fn marks(entries: &[Entry]) -> Vec<(String, Option<SecretMark>)> {
        texts(entries)
            .into_iter()
            .zip(entries.iter().map(|e| e.secret))
            .collect()
    }

    fn passwords_rule(app: &str) -> AppRules {
        [(AppId::from(app), AppRule::Passwords)]
            .into_iter()
            .collect()
    }

    #[test]
    fn a_likely_password_is_marked_on_capture_and_other_copies_are_not() {
        let dir = test_dir("svc-secret-mark");
        let pasteboard = FakePasteboard::new();
        let service = start(&pasteboard, &dir);
        copy_from(&service, &pasteboard, PASSWORD, Some("com.apple.Notes"));
        copy_from(&service, &pasteboard, "just words", None);
        copy_from(
            &service,
            &pasteboard,
            "https://example.com/Xk9mP2vL5q",
            None,
        );
        pasteboard.copy(content(PasteboardContent::Image(
            content::tests::png_header(1, 1),
        )));
        wait_for(&service, |e| e.len() == 4);
        pasteboard.copy(content(PasteboardContent::Files(vec![PathBuf::from(
            "/tmp/vQ8nRt2LmX4pK7sB",
        )])));
        let entries = wait_for(&service, |e| e.len() == 5);
        let got: Vec<Option<SecretMark>> = entries.iter().map(|e| e.secret).collect();
        assert_eq!(got, [None, None, None, None, Some(SecretMark::Likely)]);
        assert_eq!(texts(&entries[4..]), [PASSWORD]);
        drop(service);
        let saved = fs::read_to_string(dir.join("history.json")).unwrap();
        assert_eq!(saved.matches(r#""secret": "likely""#).count(), 1, "{saved}");
    }

    #[test]
    fn with_detection_off_nothing_is_marked_and_a_passwords_rule_does_nothing() {
        let dir = test_dir("svc-secret-off");
        let pasteboard = FakePasteboard::new();
        let shared = expiring();
        shared.set_secret_settings(mode(PasswordMode::Off));
        shared.set_app_rules(passwords_rule("com.vault"));
        let service = start_with(&pasteboard, &dir, &shared);
        copy_from(&service, &pasteboard, PASSWORD, Some("com.vault"));
        assert_eq!(marks(&service.entries()), [(PASSWORD.to_string(), None)]);
        assert_eq!(shared.held_password_app(), None);
    }

    #[test]
    fn the_mark_survives_a_copy_back_a_keep_and_a_restart() {
        let dir = test_dir("svc-secret-keep");
        let pasteboard = FakePasteboard::new();
        let shared = expiring();
        let service = start_with(&pasteboard, &dir, &shared);
        copy_from(&service, &pasteboard, PASSWORD, Some("com.a"));
        copy_from(&service, &pasteboard, "other", None);
        let id = service.entries()[1].id.clone();
        shared
            .own_write(
                &pasteboard,
                || {
                    pasteboard.copy_text(PASSWORD);
                    Ok(())
                },
                || Ok(()),
            )
            .unwrap();
        let entries = wait_for(&service, |e| texts(e)[0] == PASSWORD);
        assert_eq!(
            (entries[0].id.as_str(), entries[0].secret),
            (id.as_str(), Some(SecretMark::Likely))
        );

        assert!(shared.keep_secret(&id).unwrap());
        assert!(!shared.keep_secret("nope").unwrap());
        copy_from(&service, &pasteboard, "other", None);
        copy_from(&service, &pasteboard, PASSWORD, Some("com.b"));
        assert_eq!(
            service.entries()[0].secret,
            Some(SecretMark::Kept),
            "never flagged again"
        );
        drop(service);
        assert!(shared.keep_secret(&id).is_err(), "not running");

        let service = start_with(&pasteboard, &dir, &shared);
        let entries = wait_for(&service, |e| e.len() == 2);
        assert_eq!(
            marks(&entries),
            [
                (PASSWORD.to_string(), Some(SecretMark::Kept)),
                ("other".to_string(), None)
            ]
        );
    }

    #[test]
    fn a_passwords_app_holds_back_its_likely_password_and_undo_brings_it_back_marked() {
        let dir = test_dir("svc-secret-hold");
        let pasteboard = FakePasteboard::new();
        let shared = expiring();
        shared.set_app_rules(passwords_rule("com.vault"));
        let changes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = changes.clone();
        shared.set_on_change(Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }));
        let service = start_with(&pasteboard, &dir, &shared);
        copy_from(&service, &pasteboard, "older", None);
        copy_from(&service, &pasteboard, "user name", Some("com.vault"));
        let before = changes.load(Ordering::SeqCst);
        pasteboard.copy(PasteboardRead::Content {
            content: PasteboardContent::Text(PASSWORD.into()),
            source_app: Some("com.vault".into()),
            rich: RichText {
                rtf: Some(b"{\\rtf1 pw}".to_vec()),
                html: None,
            },
        });
        let deadline = Instant::now() + PATIENCE;
        while shared.held_password_app().is_none() && Instant::now() < deadline {
            thread::sleep(POLL);
        }
        assert_eq!(shared.held_password_app().as_deref(), Some("com.vault"));
        assert!(
            changes.load(Ordering::SeqCst) > before,
            "the hold is reported"
        );
        assert_eq!(
            texts(&service.entries()),
            ["user name", "older"],
            "not kept"
        );
        assert_eq!(
            files_in(&dir, "rich"),
            0,
            "its formatting waits in memory for the undo"
        );
        let saved = fs::read_to_string(dir.join("history.json")).unwrap();
        assert!(!saved.contains(PASSWORD), "never saved: {saved}");

        assert!(shared.undo_never_save().unwrap());
        let entries = service.entries();
        assert_eq!(texts(&entries), [PASSWORD, "user name", "older"]);
        assert_eq!(entries[0].secret, Some(SecretMark::Likely));
        assert_eq!(
            entries[0].app().and_then(AppId::as_bundle),
            Some("com.vault")
        );
        assert!(entries[0].has_rich());
        assert_eq!(files_in(&dir, "rich"), 1, "written once brought back");
        assert_eq!(
            service.rich_text(&entries[0]).rtf.as_deref(),
            Some(b"{\\rtf1 pw}".as_slice())
        );
        assert_eq!(
            shared.app_rules(),
            passwords_rule("com.vault"),
            "the rule stays"
        );
        assert_eq!(shared.held_password_app(), None);
        assert!(!shared.undo_never_save().unwrap(), "only once");
    }

    #[test]
    fn a_held_password_goes_for_good_when_its_window_ends() {
        let dir = test_dir("svc-secret-hold-end");
        let pasteboard = FakePasteboard::new();
        let shared = expiring();
        shared.set_app_rules(passwords_rule("com.vault"));
        let service = start_with(&pasteboard, &dir, &shared);
        pasteboard.copy(PasteboardRead::Content {
            content: PasteboardContent::Text(PASSWORD.into()),
            source_app: Some("com.vault".into()),
            rich: RichText {
                rtf: Some(b"{\\rtf1 pw}".to_vec()),
                html: None,
            },
        });
        let deadline = Instant::now() + PATIENCE;
        while shared.held_password_app().is_none() && Instant::now() < deadline {
            thread::sleep(POLL);
        }
        let held_at = Instant::now();
        shared.finish_expired_hold(held_at + PASSWORD_UNDO_WINDOW - Duration::from_secs(1));
        assert_eq!(
            shared.held_password_app().as_deref(),
            Some("com.vault"),
            "window - 1 s"
        );
        shared.finish_expired_hold(held_at + PASSWORD_UNDO_WINDOW);
        assert_eq!(shared.held_password_app(), None, "at the window");
        assert_eq!(files_in(&dir, "rich"), 0);
        assert!(!shared.undo_never_save().unwrap());
        assert_eq!(service.entries(), []);
        assert!(PASSWORD_UNDO_WINDOW > crate::ui::apps_logic::UNDO_WINDOW);
    }

    /// Writes `history.json` with `entries` (written as JSON objects) into `dir`.
    fn write_history(dir: &std::path::Path, entries: &[serde_json::Value]) {
        let file = serde_json::json!({ "version": 1, "entries": entries });
        fs::write(dir.join("history.json"), serde_json::to_vec(&file).unwrap()).unwrap();
    }

    fn saved_entry(
        id: &str,
        text: &str,
        age: u64,
        pinned: bool,
        secret: Option<&str>,
    ) -> serde_json::Value {
        let mut entry = serde_json::json!({
            "id": id, "kind": { "type": "text", "text": text },
            "created_at": unix_now() - age, "pinned": pinned, "source_app": null,
        });
        if let Some(secret) = secret {
            entry["secret"] = secret.into();
        }
        entry
    }

    #[test]
    fn an_expired_likely_password_is_deleted_on_load_unless_pinned_or_kept() {
        let dir = test_dir("svc-secret-load");
        let old = LIKELY_SECRET_LIFETIME_SECS + 60;
        let mut expired = saved_entry("gone", "Xk9mP2vL5qWz", old, false, Some("likely"));
        expired["rich"] = serde_json::json!({ "html": "gone.html" });
        fs::create_dir_all(dir.join("rich")).unwrap();
        fs::write(dir.join("rich").join("gone.html"), b"<b>x</b>").unwrap();
        write_history(
            &dir,
            &[
                expired,
                saved_entry("pinned", "Pq8mR2vL5qWz", old, true, Some("likely")),
                saved_entry("kept", "Kq8mR2vL5qWz", old, false, Some("kept")),
                saved_entry("fresh", "Fq8mR2vL5qWz", 10, false, Some("likely")),
                saved_entry("plain", "plain", old, false, None),
            ],
        );
        let pasteboard = FakePasteboard::new();
        let service = start(&pasteboard, &dir);
        let entries = wait_for(&service, |e| e.len() == 4);
        let ids: Vec<&str> = entries.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["pinned", "kept", "fresh", "plain"]);
        assert_eq!(files_in(&dir, "rich"), 0, "its files went too");
        drop(service);
        assert!(
            !fs::read_to_string(dir.join("history.json"))
                .unwrap()
                .contains("gone")
        );
    }

    #[test]
    fn with_auto_delete_off_an_expired_likely_password_stays() {
        let dir = test_dir("svc-secret-keep-all");
        write_history(
            &dir,
            &[saved_entry(
                "old",
                "Xk9mP2vL5qWz",
                LIKELY_SECRET_LIFETIME_SECS * 3,
                false,
                Some("likely"),
            )],
        );
        let shared = expiring();
        shared.set_secret_settings(mode(PasswordMode::Mark));
        let pasteboard = FakePasteboard::new();
        let service = start_with(&pasteboard, &dir, &shared);
        wait_for(&service, |e| !e.is_empty());
        settle(&pasteboard);
        assert_eq!(service.entries().len(), 1);
    }

    #[test]
    fn the_poll_deletes_a_likely_password_once_it_is_due() {
        let dir = test_dir("svc-secret-tick");
        write_history(
            &dir,
            &[
                saved_entry(
                    "due",
                    "Xk9mP2vL5qWz",
                    LIKELY_SECRET_LIFETIME_SECS - 1,
                    false,
                    Some("likely"),
                ),
                saved_entry(
                    "plain",
                    "plain",
                    LIKELY_SECRET_LIFETIME_SECS * 3,
                    false,
                    None,
                ),
            ],
        );
        let service = start(&FakePasteboard::new(), &dir);
        let deadline = Instant::now() + PATIENCE;
        let mut entries = service.entries();
        while entries.len() != 1 && Instant::now() < deadline {
            thread::sleep(POLL);
            entries = service.entries();
        }
        let ids: Vec<&str> = entries.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["plain"]);
    }

    #[test]
    fn sweeping_at_the_lifetime_boundary_and_without_likely_entries_reports_nothing() {
        let dir = test_dir("svc-secret-sweep");
        let created = unix_now() - 30;
        let mut likely = saved_entry("likely", "Xk9mP2vL5qWz", 30, false, Some("likely"));
        likely["created_at"] = created.into();
        write_history(
            &dir,
            &[likely, saved_entry("plain", "plain", 30, false, None)],
        );
        let shared = expiring();
        let changes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = changes.clone();
        shared.set_on_change(Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }));
        let pasteboard = FakePasteboard::new();
        let service = start_with(&pasteboard, &dir, &shared);
        wait_for(&service, |e| e.len() == 2);
        // The load notifies after the entries are in; then let the polls add any.
        let deadline = Instant::now() + PATIENCE;
        while changes.load(Ordering::SeqCst) == 0 && Instant::now() < deadline {
            thread::sleep(POLL);
        }
        settle(&pasteboard);
        let loaded = changes.load(Ordering::SeqCst);
        assert_eq!(loaded, 1, "only the load, no notice from the polls");
        shared
            .sweep_secrets(created + LIKELY_SECRET_LIFETIME_SECS - 1)
            .unwrap();
        assert_eq!(
            (service.entries().len(), changes.load(Ordering::SeqCst)),
            (2, loaded),
            "5 min - 1 s"
        );
        shared
            .sweep_secrets(created + LIKELY_SECRET_LIFETIME_SECS)
            .unwrap();
        assert_eq!(texts(&service.entries()), ["plain"], "at 5 min");
        assert_eq!(changes.load(Ordering::SeqCst), loaded + 1);
        shared
            .sweep_secrets(created + 100 * LIKELY_SECRET_LIFETIME_SECS)
            .unwrap();
        settle(&pasteboard);
        assert_eq!(
            changes.load(Ordering::SeqCst),
            loaded + 1,
            "no Likely entry: no wake-up"
        );
    }

    #[test]
    fn a_busy_copy_is_read_again_a_bounded_number_of_polls() {
        let mut busy = BusyRetries::default();
        for try_ in 1..=BUSY_RETRIES {
            assert!(busy.retry(7), "try {try_} of copy 7");
        }
        assert!(!busy.retry(7), "one past the bound");
        assert!(!busy.retry(7), "and after it");
        assert!(busy.retry(8), "a new copy starts over");
        assert!(busy.retry(7), "so does an older count seen again");
    }

    /// A pasteboard whose next `busy` reads find it held by another app.
    struct Held {
        pasteboard: FakePasteboard,
        busy: Arc<std::sync::atomic::AtomicU32>,
        reads: Arc<std::sync::atomic::AtomicU32>,
    }

    impl Pasteboard for Held {
        fn change_count(&self) -> i64 {
            self.pasteboard.change_count()
        }

        fn read(&self) -> anyhow::Result<PasteboardRead> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            let held = self
                .busy
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                    left.checked_sub(1)
                })
                .is_ok();
            if held {
                return Err(anyhow::Error::from(toolcrab_platform::PasteboardBusy)
                    .context("opening the clipboard"));
            }
            self.pasteboard.read()
        }

        fn frontmost_app(&self) -> Option<AppId> {
            self.pasteboard.frontmost_app()
        }

        fn write(
            &self,
            content: &PasteboardContent,
            rich: &RichText,
            concealed: bool,
        ) -> anyhow::Result<()> {
            self.pasteboard.write(content, rich, concealed)
        }
    }

    fn start_held(dir: &std::path::Path) -> (ClipboardService, Held) {
        let pasteboard = FakePasteboard::new();
        let probe = Held {
            pasteboard: pasteboard.clone(),
            busy: Arc::default(),
            reads: Arc::default(),
        };
        let service = ClipboardService::start(
            Box::new(Held {
                pasteboard,
                busy: probe.busy.clone(),
                reads: probe.reads.clone(),
            }),
            dir.to_path_buf(),
            POLL,
            expiring(),
            excluded,
        );
        settle(&probe.pasteboard);
        (service, probe)
    }

    #[test]
    fn a_copy_found_busy_is_recorded_once_the_clipboard_is_free() {
        let dir = test_dir("svc-busy-then-free");
        let (service, probe) = start_held(&dir);
        probe.busy.store(BUSY_RETRIES, Ordering::SeqCst);
        probe.pasteboard.copy_text("held for a moment");
        let entries = wait_for(&service, |entries| !entries.is_empty());
        assert_eq!(
            texts(&entries),
            ["held for a moment"],
            "the last retry reads it"
        );
        settle(&probe.pasteboard);
        assert_eq!(texts(&service.entries()), ["held for a moment"], "once");
    }

    #[test]
    fn a_copy_busy_past_the_bound_is_given_up_and_the_next_copy_is_recorded() {
        let dir = test_dir("svc-busy-for-good");
        let (service, probe) = start_held(&dir);
        let before = probe.reads.load(Ordering::SeqCst);
        probe.busy.store(u32::MAX, Ordering::SeqCst);
        probe.pasteboard.copy_text("never readable");
        for _ in 0..BUSY_RETRIES + 3 {
            settle(&probe.pasteboard);
        }
        assert_eq!(
            probe.reads.load(Ordering::SeqCst),
            before + BUSY_RETRIES + 1,
            "the first read and every retry, then no more"
        );
        assert!(service.entries().is_empty());
        probe.busy.store(0, Ordering::SeqCst);
        probe.pasteboard.copy_text("the next copy");
        let entries = wait_for(&service, |entries| !entries.is_empty());
        assert_eq!(texts(&entries), ["the next copy"]);
    }

    /// A pasteboard on which a user copy lands while the watcher reads it: `during_read` runs
    /// once, inside the next `read`, before the content is taken.
    struct CopiedDuringRead {
        pasteboard: FakePasteboard,
        during_read: Arc<Mutex<Option<PasteboardRead>>>,
    }

    impl Pasteboard for CopiedDuringRead {
        fn change_count(&self) -> i64 {
            self.pasteboard.change_count()
        }

        fn read(&self) -> anyhow::Result<PasteboardRead> {
            if let Some(copy) = lock(&self.during_read).take() {
                self.pasteboard.copy(copy);
            }
            self.pasteboard.read()
        }

        fn frontmost_app(&self) -> Option<AppId> {
            self.pasteboard.frontmost_app()
        }

        fn write(
            &self,
            content: &PasteboardContent,
            rich: &RichText,
            concealed: bool,
        ) -> anyhow::Result<()> {
            self.pasteboard.write(content, rich, concealed)
        }
    }

    #[test]
    fn a_user_copy_right_after_an_own_write_is_recorded_once_as_the_users() {
        let dir = test_dir("svc-own-then-user");
        let pasteboard = FakePasteboard::new();
        let during_read = Arc::new(Mutex::new(None));
        let (shared, notices) = noticed(SecretSettings::default());
        let service = ClipboardService::start(
            Box::new(CopiedDuringRead {
                pasteboard: pasteboard.clone(),
                during_read: during_read.clone(),
            }),
            dir.to_path_buf(),
            POLL,
            shared.clone(),
            excluded,
        );
        settle(&pasteboard);
        *lock(&during_read) = Some(with_rtf("the user's words", "com.example.Notes"));
        shared
            .own_write(
                &pasteboard,
                || {
                    pasteboard.write(
                        &PasteboardContent::Text("own".into()),
                        &RichText::default(),
                        false,
                    )
                },
                || Ok(()),
            )
            .unwrap();
        wait_for(&service, |entries| {
            entries
                .first()
                .is_some_and(|e| e.source_app.is_some() && e.rich.is_some())
        });
        settle(&pasteboard);
        let entries = service.entries();
        assert_eq!(texts(&entries), ["the user's words"], "recorded once");
        assert_eq!(
            entries[0].source_app.as_ref().and_then(AppId::as_bundle),
            Some("com.example.Notes")
        );
        assert!(entries[0].rich.is_some(), "its formatting is kept");
        assert_eq!(
            texts_of(&notices),
            ["Copied"],
            "one notice, for the user's copy"
        );
    }

    #[test]
    fn a_copy_from_a_never_app_right_after_an_own_write_is_not_saved() {
        let dir = test_dir("svc-own-then-never");
        let pasteboard = FakePasteboard::new();
        let during_read = Arc::new(Mutex::new(None));
        let (shared, notices) = noticed(SecretSettings::default());
        shared.set_app_rules(never("com.example.Vault"));
        let service = ClipboardService::start(
            Box::new(CopiedDuringRead {
                pasteboard: pasteboard.clone(),
                during_read: during_read.clone(),
            }),
            dir.to_path_buf(),
            POLL,
            shared.clone(),
            excluded,
        );
        settle(&pasteboard);
        *lock(&during_read) = Some(text_from("vault secret words", "com.example.Vault"));
        shared
            .own_write(
                &pasteboard,
                || {
                    pasteboard.write(
                        &PasteboardContent::Text("own".into()),
                        &RichText::default(),
                        false,
                    )
                },
                || Ok(()),
            )
            .unwrap();
        settle(&pasteboard);
        settle(&pasteboard);
        assert_eq!(
            texts(&service.entries()),
            Vec::<String>::new(),
            "nothing kept"
        );
        let saved = fs::read_to_string(dir.join("history.json")).unwrap_or_default();
        assert!(!saved.contains("vault"), "{saved}");
        assert_eq!(texts_of(&notices), Vec::<String>::new());
    }

    /// A write that failed before it touched the pasteboard, as a copy whose entry is gone.
    fn failed_before_writing(shared: &Shared, pasteboard: &FakePasteboard) {
        let answer = shared.own_write(
            pasteboard,
            || anyhow::bail!("the write failed"),
            || -> Result<()> { panic!("not after a failed write") },
        );
        assert_eq!(answer.unwrap_err().to_string(), "the write failed");
    }

    /// A write that failed with `error` before it changed the pasteboard, while `meanwhile`
    /// (another app's copy) landed and moved the count.
    fn failed_untouched(
        shared: &Shared,
        pasteboard: &FakePasteboard,
        error: anyhow::Error,
        meanwhile: impl FnOnce(),
    ) {
        let answer = shared.own_write(
            pasteboard,
            || {
                meanwhile();
                Err(error)
            },
            || -> Result<()> { panic!("not after a failed write") },
        );
        assert!(toolcrab_platform::is_pasteboard_untouched(
            &answer.unwrap_err()
        ));
    }

    /// As a Windows write that found the clipboard held by another app.
    fn busy() -> anyhow::Error {
        anyhow::Error::from(toolcrab_platform::PasteboardBusy).context("opening the clipboard")
    }

    /// As an X11 claim that another app's copy beat.
    fn claim_lost() -> anyhow::Error {
        anyhow::anyhow!("another app took the clipboard first")
            .context(toolcrab_platform::PasteboardUntouched)
    }

    #[test]
    fn a_never_apps_copy_during_a_write_that_found_the_clipboard_busy_is_not_saved() {
        let dir = test_dir("svc-own-busy-never");
        let pasteboard = FakePasteboard::new();
        let (shared, notices) = noticed(SecretSettings::default());
        shared.set_app_rules(never("com.example.Vault"));
        let service = start_with(&pasteboard, &dir, &shared);
        settle(&pasteboard);
        failed_untouched(&shared, &pasteboard, busy(), || {
            pasteboard.copy(text_from("vault secret words", "com.example.Vault"));
        });
        assert_eq!(shared.own_write_at(pasteboard.change_count()), None);
        settle(&pasteboard);
        settle(&pasteboard);
        assert_eq!(texts(&service.entries()), Vec::<String>::new());
        assert_eq!(texts_of(&notices), Vec::<String>::new());
    }

    #[test]
    fn an_app_copy_during_a_claim_it_beat_is_recorded_as_the_apps() {
        let dir = test_dir("svc-own-claim-lost");
        let pasteboard = FakePasteboard::new();
        let (shared, notices) = noticed(SecretSettings::default());
        let service = start_with(&pasteboard, &dir, &shared);
        settle(&pasteboard);
        failed_untouched(&shared, &pasteboard, claim_lost(), || {
            pasteboard.copy(text_from("notes words", "com.example.Notes"));
        });
        let entries = wait_for(&service, |e| !e.is_empty());
        assert_eq!(texts(&entries), ["notes words"]);
        assert_eq!(
            entries[0].source_app.as_ref().and_then(AppId::as_bundle),
            Some("com.example.Notes")
        );
        settle(&pasteboard);
        assert_eq!(texts_of(&notices), ["Copied"]);
    }

    #[test]
    fn a_never_apps_copy_after_a_write_failed_before_writing_is_not_saved() {
        let dir = test_dir("svc-own-failed-never");
        let pasteboard = FakePasteboard::new();
        let (shared, notices) = noticed(SecretSettings::default());
        shared.set_app_rules(never("com.example.Vault"));
        let service = start_with(&pasteboard, &dir, &shared);
        settle(&pasteboard);
        failed_before_writing(&shared, &pasteboard);
        pasteboard.copy(text_from("vault secret words", "com.example.Vault"));
        assert_eq!(shared.own_write_at(pasteboard.change_count()), None);
        settle(&pasteboard);
        settle(&pasteboard);
        assert_eq!(texts(&service.entries()), Vec::<String>::new());
        assert_eq!(texts_of(&notices), Vec::<String>::new());
    }

    #[test]
    fn an_app_copy_after_a_write_failed_before_writing_is_recorded_as_the_apps() {
        let dir = test_dir("svc-own-failed-app");
        let pasteboard = FakePasteboard::new();
        let (shared, notices) = noticed(SecretSettings::default());
        let service = start_with(&pasteboard, &dir, &shared);
        settle(&pasteboard);
        failed_before_writing(&shared, &pasteboard);
        pasteboard.copy(text_from("notes words", "com.example.Notes"));
        let entries = wait_for(&service, |e| !e.is_empty());
        assert_eq!(texts(&entries), ["notes words"]);
        assert_eq!(
            entries[0].source_app.as_ref().and_then(AppId::as_bundle),
            Some("com.example.Notes")
        );
        settle(&pasteboard);
        assert_eq!(texts_of(&notices), ["Copied"]);
    }

    #[test]
    fn a_write_that_moved_the_count_is_own_unless_it_failed_before_changing_anything() {
        let pasteboard = FakePasteboard::new();
        let shared = expiring();
        let start = pasteboard.change_count();
        failed_before_writing(&shared, &pasteboard);
        assert_eq!(
            shared.own_write_at(start),
            None,
            "a failed write, no change"
        );

        let answer = shared.own_write(&pasteboard, || Ok(()), || Ok(7));
        assert_eq!(answer.unwrap(), 7, "the steps after a good write answer");
        assert_eq!(
            shared.own_write_at(start),
            None,
            "a write that changed nothing"
        );

        shared
            .own_write(
                &pasteboard,
                || {
                    pasteboard.copy_text("own");
                    Ok(())
                },
                || Ok(()),
            )
            .unwrap();
        let own = pasteboard.change_count();
        assert_ne!(own, start);
        assert_eq!(shared.own_write_at(own), Some(false));

        failed_before_writing(&shared, &pasteboard);
        assert_eq!(
            shared.own_write_at(own),
            Some(false),
            "a failed write keeps the last own one"
        );

        let answer = shared.own_write(
            &pasteboard,
            || {
                pasteboard.copy_text("plain only");
                anyhow::bail!("the formatting was not written")
            },
            || -> Result<()> { panic!("not after a failed write") },
        );
        assert!(answer.is_err());
        let partial = pasteboard.change_count();
        assert_ne!(partial, own);
        assert_eq!(
            shared.own_write_at(partial),
            Some(false),
            "a write that failed after changing the pasteboard"
        );

        for error in [busy(), claim_lost()] {
            failed_untouched(&shared, &pasteboard, error, || {
                pasteboard.copy_text("app's")
            });
            let app = pasteboard.change_count();
            assert_ne!(app, partial);
            assert_eq!(
                shared.own_write_at(app),
                None,
                "a write that failed before changing the pasteboard while the count moved"
            );
            assert_eq!(
                shared.own_write_at(partial),
                Some(false),
                "it keeps the last own one"
            );
        }

        let answer = shared.own_write(
            &pasteboard,
            || {
                pasteboard.copy_text("unsaved");
                Ok(())
            },
            || -> Result<()> { anyhow::bail!("history not saved") },
        );
        assert_eq!(answer.unwrap_err().to_string(), "history not saved");
        let unsaved = pasteboard.change_count();
        assert_ne!(unsaved, partial);
        assert_eq!(
            shared.own_write_at(unsaved),
            Some(false),
            "the steps after a good write do not decide"
        );
    }

    #[test]
    fn a_write_that_failed_after_changing_the_pasteboard_is_recorded_as_own() {
        let dir = test_dir("svc-own-failed-late");
        let pasteboard = FakePasteboard::new();
        let (shared, notices) = noticed(SecretSettings::default());
        shared.set_app_rules(never("com.example.Vault"));
        let service = start_with(&pasteboard, &dir, &shared);
        copy_from(&service, &pasteboard, "first", None);
        pasteboard.polls(&[(Some("com.example.Vault"), None)]);
        assert!(pasteboard.wait_polls());
        let answer = shared.own_write(
            &pasteboard,
            || {
                pasteboard.copy_text("own words");
                anyhow::bail!("the formatting was not written")
            },
            || -> Result<()> { panic!("not after a failed write") },
        );
        assert!(answer.is_err());
        let entries = wait_for(&service, |e| e.len() == 2);
        assert_eq!(
            texts(&entries),
            ["own words", "first"],
            "the Never app in front"
        );
        assert_eq!(entries[0].source_app, None, "the own write names no app");
        settle(&pasteboard);
        assert_eq!(texts_of(&notices), ["Copied"], "for the first copy only");
    }

    #[test]
    fn a_good_write_whose_history_step_failed_is_recorded_as_own() {
        let dir = test_dir("svc-own-then-failed");
        let pasteboard = FakePasteboard::new();
        let (shared, notices) = noticed(SecretSettings::default());
        let service = start_with(&pasteboard, &dir, &shared);
        settle(&pasteboard);
        let answer = shared.own_write(
            &pasteboard,
            || {
                pasteboard.write(
                    &PasteboardContent::Text("own words".into()),
                    &RichText::default(),
                    false,
                )
            },
            || -> Result<()> { anyhow::bail!("history not saved") },
        );
        assert_eq!(answer.unwrap_err().to_string(), "history not saved");
        let entries = wait_for(&service, |e| !e.is_empty());
        assert_eq!(texts(&entries), ["own words"]);
        assert_eq!(entries[0].source_app, None);
        settle(&pasteboard);
        assert_eq!(texts_of(&notices), Vec::<String>::new(), "no Copied");
    }

    /// A shared state whose notices land in the returned receiver.
    fn noticed(settings: SecretSettings) -> (Arc<Shared>, mpsc::Receiver<Notice>) {
        let shared = expiring();
        shared.set_secret_settings(settings);
        let notices = notices_of(&shared);
        (shared, notices)
    }

    /// The notices `shared` posts from now on.
    fn notices_of(shared: &Shared) -> mpsc::Receiver<Notice> {
        let notifier = Notifier::default();
        let (sender, notices) = mpsc::channel();
        let sender = Mutex::new(sender);
        notifier.connect(Box::new(move |glance| {
            if let toolcrab_core::notice::Glance::Notice(notice) = glance {
                let _ = lock(&sender).send(notice);
            }
        }));
        shared.set_notifier(notifier);
        notices
    }

    fn texts_of(notices: &mpsc::Receiver<Notice>) -> Vec<String> {
        notices
            .try_iter()
            .map(|notice| english(&notice.text))
            .collect()
    }

    #[test]
    fn password_notices_split_their_words_over_both_ears_with_one_kind() {
        let parts = |notice: Notice| {
            assert_eq!(
                (notice.kind, notice.glyph, notice.duration),
                (PASSWORD_NOTICE, Glyph::Lock, PASSWORD_NOTICE_DURATION)
            );
            let detail = notice.detail.map(|detail| match detail {
                toolcrab_core::notice::Detail::Text(text) => english(&text),
                other => panic!("{other:?}"),
            });
            (english(&notice.text), detail)
        };
        let detail = |text: &str| Some(text.to_string());
        assert_eq!(parts(password_notice()), ("Password?".to_string(), None));
        assert_eq!(
            parts(password_deleted_notice()),
            ("Password".to_string(), detail("deleted"))
        );
        assert_eq!(
            parts(password_skipped_notice()),
            ("Password".to_string(), detail("not saved"))
        );
    }

    #[test]
    fn a_new_likely_password_posts_password_instead_of_copied_and_never_its_text() {
        let dir = test_dir("svc-secret-notice");
        let pasteboard = FakePasteboard::new();
        let (shared, notices) = noticed(mode(PasswordMode::Expire));
        let service = start_with(&pasteboard, &dir, &shared);
        copy_from(&service, &pasteboard, PASSWORD, Some("com.a"));
        settle(&pasteboard);
        let posted: Vec<Notice> = notices.try_iter().collect();
        assert_eq!(posted, [password_notice()]);
        assert_eq!(
            (posted[0].kind, posted[0].glyph, posted[0].duration),
            (PASSWORD_NOTICE, Glyph::Lock, Duration::from_secs(4))
        );
        assert!(!format!("{posted:?}").contains(PASSWORD));

        copy_from(&service, &pasteboard, "other", None);
        copy_from(&service, &pasteboard, PASSWORD, Some("com.b"));
        settle(&pasteboard);
        assert_eq!(
            texts_of(&notices),
            ["Copied", "Copied"],
            "a copy again of a marked entry is no new password"
        );
        shared
            .own_write(
                &pasteboard,
                || {
                    pasteboard.copy_text("other");
                    Ok(())
                },
                || Ok(()),
            )
            .unwrap();
        wait_for(&service, |e| texts(e)[0] == "other");
        settle(&pasteboard);
        assert_eq!(texts_of(&notices), Vec::<String>::new(), "our own write");
    }

    #[test]
    fn a_pasted_dictations_writes_leave_no_notice_entry_or_held_password() {
        for mode in PasswordMode::ALL {
            let dir = test_dir("svc-dictation-paste");
            let pasteboard = FakePasteboard::new();
            let (shared, notices) = noticed(super::tests::mode(mode));
            let service = start_with(&pasteboard, &dir, &shared);
            for read in [
                PasteboardRead::Concealed,
                PasteboardRead::Concealed,
                PasteboardRead::Empty,
            ] {
                pasteboard.copy(read);
                assert!(pasteboard.wait_read(), "{mode:?}");
            }
            settle(&pasteboard);
            assert_eq!(service.entries(), [], "{mode:?}");
            assert_eq!(texts_of(&notices), Vec::<String>::new(), "{mode:?}");
            assert_eq!(shared.held_password(), None, "{mode:?}");
            copy_from(&service, &pasteboard, "after", None);
            settle(&pasteboard);
            assert_eq!(
                texts_of(&notices),
                ["Copied"],
                "{mode:?}: a real copy still tells"
            );
        }
    }

    #[test]
    fn a_kept_or_loaded_likely_password_posts_no_password_notice() {
        let dir = test_dir("svc-secret-notice-load");
        write_history(
            &dir,
            &[saved_entry("pw", PASSWORD, 0, false, Some("likely"))],
        );
        let pasteboard = FakePasteboard::new();
        let (shared, notices) = noticed(mode(PasswordMode::Expire));
        let service = start_with(&pasteboard, &dir, &shared);
        wait_for(&service, |e| !e.is_empty());
        settle(&pasteboard);
        assert_eq!(texts_of(&notices), Vec::<String>::new(), "on load");
        assert!(shared.keep_secret("pw").unwrap());
        copy_from(&service, &pasteboard, "other", None);
        copy_from(&service, &pasteboard, PASSWORD, None);
        settle(&pasteboard);
        assert_eq!(texts_of(&notices), ["Copied", "Copied"], "kept");
    }

    #[test]
    fn with_the_signal_off_a_likely_password_is_marked_and_only_copied_shows() {
        let dir = test_dir("svc-secret-notice-off");
        let pasteboard = FakePasteboard::new();
        let (shared, notices) = noticed(SecretSettings {
            signal: false,
            ..mode(PasswordMode::Expire)
        });
        shared.set_app_rules(passwords_rule("com.vault"));
        let service = start_with(&pasteboard, &dir, &shared);
        copy_from(&service, &pasteboard, PASSWORD, Some("com.a"));
        assert_eq!(service.entries()[0].secret, Some(SecretMark::Likely));
        pasteboard.copy(text_from("Xk9#mP2$vL5@nQ8&", "com.vault"));
        let deadline = Instant::now() + PATIENCE;
        while shared.held_password_app().is_none() && Instant::now() < deadline {
            thread::sleep(POLL);
        }
        assert_eq!(shared.held_password_app().as_deref(), Some("com.vault"));
        settle(&pasteboard);
        assert_eq!(texts_of(&notices), ["Copied"]);
    }

    #[test]
    fn a_held_password_posts_password_deleted() {
        let dir = test_dir("svc-secret-notice-held");
        let pasteboard = FakePasteboard::new();
        let (shared, notices) = noticed(mode(PasswordMode::Expire));
        shared.set_app_rules(passwords_rule("com.vault"));
        let _service = start_with(&pasteboard, &dir, &shared);
        pasteboard.copy(text_from(PASSWORD, "com.vault"));
        let deadline = Instant::now() + PATIENCE;
        while shared.held_password_app().is_none() && Instant::now() < deadline {
            thread::sleep(POLL);
        }
        settle(&pasteboard);
        let posted: Vec<Notice> = notices.try_iter().collect();
        assert_eq!(posted, [password_deleted_notice()]);
        assert_eq!(
            posted[0].kind, PASSWORD_NOTICE,
            "replaces \"Password?\" in place"
        );
    }

    #[test]
    fn always_delete_passwords_takes_the_entry_sets_the_rule_and_undo_brings_both_back() {
        let dir = test_dir("svc-secret-rule");
        let pasteboard = FakePasteboard::new();
        let shared = expiring();
        let changes: Arc<Mutex<RuleChanges>> = Arc::default();
        let record = changes.clone();
        shared.set_on_rule_change(Arc::new(move |app, rule| {
            lock(&record).push((app.to_string(), rule));
        }));
        let service = start_with(&pasteboard, &dir, &shared);
        copy_from(&service, &pasteboard, "older", None);
        copy_from(&service, &pasteboard, PASSWORD, Some("com.site"));
        copy_from(&service, &pasteboard, "newer", None);
        let id = service.entries()[1].id.clone();
        assert_eq!(
            shared
                .delete_passwords_from(&id)
                .unwrap()
                .as_ref()
                .and_then(AppId::as_bundle),
            Some("com.site")
        );
        assert_eq!(texts(&service.entries()), ["newer", "older"]);
        assert_eq!(shared.app_rules(), passwords_rule("com.site"));
        assert!(!saved_texts(&dir).contains(&PASSWORD.to_string()));
        assert_eq!(shared.held_password_app(), None, "not a held password");

        assert!(shared.undo_never_save().unwrap());
        let entries = service.entries();
        assert_eq!(texts(&entries), ["newer", PASSWORD, "older"]);
        assert_eq!(entries[1].id, id);
        assert_eq!(entries[1].secret, Some(SecretMark::Likely));
        assert_eq!(shared.app_rules(), AppRules::new(), "the rule went too");
        assert_eq!(
            *lock(&changes),
            [
                ("com.site".to_string(), Some(AppRule::Passwords)),
                ("com.site".to_string(), None)
            ]
        );
        assert_eq!(shared.delete_passwords_from("nope").unwrap(), None);
    }

    /// Waits (`PATIENCE` at most) until a copy is held; returns it.
    fn wait_held(shared: &Shared) -> Option<HeldCopy> {
        let deadline = Instant::now() + PATIENCE;
        while shared.held_password().is_none() && Instant::now() < deadline {
            thread::sleep(POLL);
        }
        shared.held_password()
    }

    fn with_rtf(text: &str, app: &str) -> PasteboardRead {
        PasteboardRead::Content {
            content: PasteboardContent::Text(text.into()),
            source_app: Some(app.into()),
            rich: RichText {
                rtf: Some(b"{\\rtf1 x}".to_vec()),
                html: None,
            },
        }
    }

    #[test]
    fn every_mode_with_a_likely_and_a_normal_copy() {
        use PasswordMode::{Expire, Mark, Off, Skip};
        for (mode, stored, mark) in [
            (Skip, false, None),
            (Expire, true, Some(SecretMark::Likely)),
            (Mark, true, Some(SecretMark::Likely)),
            (Off, true, None),
        ] {
            let dir = test_dir(&format!("svc-mode-{}", mode.as_config()));
            let pasteboard = FakePasteboard::new();
            let shared = Arc::new(Shared::default());
            shared.set_secret_settings(super::tests::mode(mode));
            let service = start_with(&pasteboard, &dir, &shared);
            copy_from(&service, &pasteboard, "normal words", Some("com.a"));
            pasteboard.copy(text_from(PASSWORD, "com.a"));
            if stored {
                wait_for(&service, |e| e.len() == 2);
            } else {
                assert!(
                    wait_held(&shared).is_some_and(|held| held.skipped),
                    "{mode:?}"
                );
            }
            settle(&pasteboard);
            let mut want = vec![("normal words".to_string(), None)];
            if stored {
                want.insert(0, (PASSWORD.to_string(), mark));
            }
            assert_eq!(marks(&service.entries()), want, "{mode:?}");
            assert_eq!(shared.held_password().is_some(), !stored, "{mode:?}");
            shared
                .sweep_secrets(unix_now() + LIKELY_SECRET_LIFETIME_SECS)
                .unwrap();
            let kept_after_5_min = service.entries().len();
            let want_after = match mode {
                Expire => 1,
                Skip => 1,
                Mark | Off => 2,
            };
            assert_eq!(kept_after_5_min, want_after, "{mode:?} after 5 min");
        }
    }

    #[test]
    fn keep_within_the_window_stores_a_kept_entry_on_top_with_its_app() {
        let dir = test_dir("svc-skip-keep");
        let pasteboard = FakePasteboard::new();
        let (shared, notices) = noticed(SecretSettings::default());
        let service = start_with(&pasteboard, &dir, &shared);
        copy_from(&service, &pasteboard, "older", None);
        pasteboard.copy(with_rtf(PASSWORD, "com.site"));
        let held = wait_held(&shared).unwrap();
        assert_eq!(
            held.app.as_ref().and_then(AppId::as_bundle),
            Some("com.site")
        );
        assert!(held.skipped);
        settle(&pasteboard);
        assert_eq!(files_in(&dir, "rich"), 0, "nothing on disk while held");
        let posted: Vec<Notice> = notices.try_iter().collect();
        assert_eq!(posted.len(), 2);
        assert_eq!(english(&posted[0].text), "Copied");
        assert_eq!(posted[1], password_skipped_notice());
        assert!(
            !fs::read_to_string(dir.join("history.json"))
                .unwrap()
                .contains(PASSWORD)
        );
        assert_eq!(shared.undo_never_save().map(|_| ()).ok(), Some(()));
        let entries = service.entries();
        assert!(shared.held_password().is_none());
        assert_eq!(
            texts(&entries),
            [PASSWORD, "older"],
            "undo also brings it back"
        );
        assert!(shared.delete_passwords_from("x").unwrap().is_none());

        pasteboard.copy(with_rtf("Xk9#mP2$vL5@nQ8&", "com.site"));
        wait_held(&shared).unwrap();
        assert!(shared.keep_held().unwrap());
        let entries = service.entries();
        assert_eq!(texts(&entries)[0], "Xk9#mP2$vL5@nQ8&");
        assert_eq!(entries[0].secret, Some(SecretMark::Kept));
        assert_eq!(
            entries[0].app().and_then(AppId::as_bundle),
            Some("com.site")
        );
        assert!(entries[0].has_rich());
        assert!(!shared.keep_held().unwrap(), "only once");
        assert!(saved_texts(&dir).contains(&"Xk9#mP2$vL5@nQ8&".to_string()));
    }

    #[test]
    fn a_skipped_password_is_gone_with_its_files_after_the_window() {
        let dir = test_dir("svc-skip-end");
        let pasteboard = FakePasteboard::new();
        let shared = Arc::new(Shared::default());
        let service = start_with(&pasteboard, &dir, &shared);
        pasteboard.copy(with_rtf(PASSWORD, "com.site"));
        wait_held(&shared).unwrap();
        assert_eq!(files_in(&dir, "rich"), 0, "nothing on disk while held");
        let at = Instant::now();
        shared.finish_expired_hold(at + PASSWORD_UNDO_WINDOW - Duration::from_secs(1));
        assert!(shared.held_password().is_some(), "window - 1 s");
        shared.finish_expired_hold(at + PASSWORD_UNDO_WINDOW);
        assert!(shared.held_password().is_none());
        assert!(!shared.keep_held().unwrap());
        assert_eq!(service.entries(), []);
        assert_eq!(files_in(&dir, "rich"), 0, "no file left");
        drop(service);
        let saved = fs::read_to_string(dir.join("history.json")).unwrap_or_default();
        assert!(!saved.contains(PASSWORD), "{saved}");
    }

    #[test]
    fn a_second_skipped_password_replaces_the_first_hold() {
        let dir = test_dir("svc-skip-two");
        let pasteboard = FakePasteboard::new();
        let shared = Arc::new(Shared::default());
        let service = start_with(&pasteboard, &dir, &shared);
        pasteboard.copy(with_rtf(PASSWORD, "com.a"));
        let first = wait_held(&shared).unwrap();
        pasteboard.copy(with_rtf("Xk9#mP2$vL5@nQ8&", "com.b"));
        let deadline = Instant::now() + PATIENCE;
        // The hold may be empty for a moment while the second copy replaces the first.
        while !shared
            .held_password()
            .is_some_and(|held| held.id != first.id)
            && Instant::now() < deadline
        {
            thread::sleep(POLL);
        }
        let second = shared.held_password().unwrap();
        assert_ne!(second.id, first.id);
        assert_eq!(
            second.app.as_ref().and_then(AppId::as_bundle),
            Some("com.b")
        );
        assert_eq!(files_in(&dir, "rich"), 0, "nothing on disk while held");
        assert!(shared.keep_held().unwrap());
        assert_eq!(texts(&service.entries()), ["Xk9#mP2$vL5@nQ8&"]);
        assert_eq!(files_in(&dir, "rich"), 1, "the kept one's formatting");
    }

    #[test]
    fn a_kept_text_copied_again_in_skip_mode_is_stored_without_asking() {
        let dir = test_dir("svc-skip-kept");
        let pasteboard = FakePasteboard::new();
        let shared = Arc::new(Shared::default());
        let service = start_with(&pasteboard, &dir, &shared);
        pasteboard.copy(text_from(PASSWORD, "com.a"));
        wait_held(&shared).unwrap();
        assert!(shared.keep_held().unwrap());
        copy_from(&service, &pasteboard, "between", None);
        copy_from(&service, &pasteboard, PASSWORD, Some("com.b"));
        assert!(shared.held_password().is_none());
        assert_eq!(
            marks(&service.entries()),
            [
                (PASSWORD.to_string(), Some(SecretMark::Kept)),
                ("between".to_string(), None)
            ]
        );
        assert_eq!(
            service.entries()[0].app().and_then(AppId::as_bundle),
            Some("com.b")
        );
    }

    #[test]
    fn a_kept_password_stays_below_the_newest_entry_copied_again_meanwhile() {
        let dir = test_dir("svc-skip-order");
        write_history(
            &dir,
            &[
                saved_entry("newest", "newest", 100, false, None),
                saved_entry("oldest", "oldest", 200, false, None),
            ],
        );
        let pasteboard = FakePasteboard::new();
        let shared = Arc::new(Shared::default());
        let service = start_with(&pasteboard, &dir, &shared);
        wait_for(&service, |e| e.len() == 2);
        pasteboard.copy(text_from(PASSWORD, "com.a"));
        wait_held(&shared).unwrap();
        pasteboard.copy_text("newest");
        assert!(pasteboard.wait_poll(), "copied again");
        assert!(shared.keep_held().unwrap());
        assert_eq!(texts(&service.entries()), ["newest", PASSWORD, "oldest"]);
        assert_eq!(saved_texts(&dir), ["newest", PASSWORD, "oldest"]);
    }

    #[test]
    fn switching_the_mode_while_a_copy_is_held_keeps_the_hold_until_it_ends() {
        let dir = test_dir("svc-skip-switch");
        let pasteboard = FakePasteboard::new();
        let shared = Arc::new(Shared::default());
        let service = start_with(&pasteboard, &dir, &shared);
        pasteboard.copy(text_from(PASSWORD, "com.a"));
        wait_held(&shared).unwrap();
        shared.set_secret_settings(mode(PasswordMode::Off));
        settle(&pasteboard);
        assert!(
            shared.held_password().is_some(),
            "still held after the switch"
        );
        copy_from(&service, &pasteboard, "Xk9#mP2$vL5@nQ8&", None);
        assert_eq!(
            service.entries()[0].secret,
            None,
            "the new mode applies to new copies"
        );
        assert!(
            shared.held_password().is_some(),
            "an ordinary copy leaves the hold"
        );
        assert!(shared.keep_held().unwrap());
        assert_eq!(
            marks(&service.entries()),
            [
                ("Xk9#mP2$vL5@nQ8&".to_string(), None),
                (PASSWORD.to_string(), Some(SecretMark::Kept)),
            ],
            "kept where it was copied"
        );

        shared.set_secret_settings(SecretSettings::default());
        pasteboard.copy(text_from("h7K#p2Qx9Lm!4Wv8", "com.a"));
        wait_held(&shared).unwrap();
        shared.set_secret_settings(mode(PasswordMode::Expire));
        shared.finish_expired_hold(Instant::now() + PASSWORD_UNDO_WINDOW);
        assert!(shared.held_password().is_none());
        assert_eq!(service.entries().len(), 2, "gone at its window in any mode");
    }

    #[test]
    fn with_the_signal_off_a_skipped_password_posts_nothing() {
        let dir = test_dir("svc-skip-quiet");
        let pasteboard = FakePasteboard::new();
        let (shared, notices) = noticed(SecretSettings {
            signal: false,
            ..SecretSettings::default()
        });
        let _service = start_with(&pasteboard, &dir, &shared);
        pasteboard.copy(text_from(PASSWORD, "com.a"));
        wait_held(&shared).unwrap();
        settle(&pasteboard);
        assert_eq!(texts_of(&notices), Vec::<String>::new());
    }
}
