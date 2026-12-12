//! Copy on select while the clipboard runs: the selection watch, made and dropped on the main
//! thread, and a thread that reads each finished selection, asks `select_copy::decide` and
//! writes the text to the pasteboard; where the text cannot be read but the app offers its own
//! Copy, it presses that and keeps or undoes the app's copy (`copy_by_menu`), also when the copy
//! comes late (`await_press`). The selected text is never logged.

use std::hash::{BuildHasher, RandomState};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Result;
use toolcrab_platform::{
    AppId, CopyOffer, DRAG_MIN, Editability, Pasteboard, PasteboardContent, PasteboardRead,
    PasteboardSnapshot, Pid, RichText, Selected, SelectionEnd, SelectionGesture, SelectionRead,
    SelectionSource, SelectionWatch,
};

use super::history::History;
use super::select_copy::{self, ChangeBy, ChangeSigns, Current, Selection, Skip, Verdict};
use super::store::Store;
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

/// How long after its tree was switched on an app may still be building it, so a read that
/// finds nothing there is tried again.
const WARMING_FOR: Duration = Duration::from_secs(3);
/// When an empty read is tried again in an app whose tree is being built, counted from it.
const RETRIES: [Duration; 4] = [
    Duration::from_millis(300),
    Duration::from_millis(800),
    Duration::from_millis(1500),
    Duration::from_millis(2500),
];

/// How long the reading thread waits for the copy of an app's pressed Copy before it goes on.
const PRESS_WAIT: Duration = Duration::from_millis(300);
/// How long after the press a change is still judged as the pressed Copy's (and the watcher
/// leaves it to the copier).
const PRESS_PENDING: Duration = Duration::from_secs(2);
/// The most bytes of clipboard content put back exactly; with more, Copy is never pressed.
const SNAPSHOT_CAP: usize = 64 * 1024 * 1024;
/// How often the clipboard is checked meanwhile.
const PRESS_POLL: Duration = Duration::from_millis(10);
/// How long after its first change the app may still be writing the clipboard.
const PRESS_SETTLE: Duration = Duration::from_millis(20);

/// When try `attempt` (from 0) reads again after an empty read in an app whose tree was set
/// about `warming` before it, counted from that read; `None`: give up.
fn retry_at(warming: Duration, attempt: usize) -> Option<Duration> {
    if warming > WARMING_FOR {
        return None;
    }
    RETRIES.get(attempt).copied()
}

/// The newest finished selection not read yet (a newer one replaces it), and whether the
/// copier stopped; the selection judged last and the gesture that pressed Copy last, while
/// watching; and how many gestures came.
#[derive(Default)]
struct Ends {
    state: Mutex<(Option<SelectionEnd>, bool)>,
    wake: Condvar,
    seen: Mutex<Option<Seen>>,
    pressed: Mutex<Option<(Pid, SelectionEnd)>>,
    gestures: AtomicU64,
    /// Keyed per copier, so `Seen` tells nothing outside this run.
    hasher: RandomState,
    /// How many ends the reading thread dealt with (read, then copied, skipped or pressed).
    #[cfg(test)]
    handled: AtomicU64,
}

/// The copier stopped (`Ends::next`).
struct Stopped;

/// A selection read: a hash of its text (never the text itself) and its app.
#[derive(PartialEq)]
struct Seen {
    text: u64,
    app: Option<AppId>,
}

impl Ends {
    fn put(&self, end: SelectionEnd) {
        lock(&self.state).0 = Some(end);
        self.wake.notify_one();
    }

    /// Takes what a watch reports: an end waits to be read; a click (most often a deselection)
    /// forgets the selection judged last and the gesture pressed last, so selecting the same
    /// text again copies it.
    fn take(&self, gesture: SelectionGesture) {
        self.gestures.fetch_add(1, Ordering::SeqCst);
        match gesture {
            SelectionGesture::Selected(end) => self.put(end),
            SelectionGesture::Click => {
                *lock(&self.seen) = None;
                *lock(&self.pressed) = None;
            }
        }
    }

    /// How many gestures came so far.
    fn gestures(&self) -> u64 {
        self.gestures.load(Ordering::SeqCst)
    }

    /// Forgets the selection waiting to be read, the one judged last and the gesture pressed
    /// last.
    fn drop_waiting(&self) {
        lock(&self.state).0 = None;
        *lock(&self.seen) = None;
        *lock(&self.pressed) = None;
    }

    /// Remembers `end` in the app `pid` as the gesture that pressed Copy last.
    fn pressed(&self, pid: Pid, end: SelectionEnd) {
        *lock(&self.pressed) = Some((pid, end));
    }

    /// Whether `end` in the app `pid` is the gesture that pressed Copy last again: pressed and
    /// released where it was, within `DRAG_MIN` each.
    fn again(&self, pid: Pid, end: SelectionEnd) -> bool {
        let near = |a: Option<(f64, f64)>, b: Option<(f64, f64)>| {
            a.zip(b)
                .is_some_and(|(a, b)| (a.0 - b.0).hypot(a.1 - b.1) < DRAG_MIN)
        };
        lock(&self.pressed).is_some_and(|(last_pid, last)| {
            last_pid == pid && near(last.at, end.at) && near(last.from, end.from)
        })
    }

    fn seen(&self, read: &SelectionRead) -> Seen {
        Seen {
            text: self.hasher.hash_one(&read.text),
            app: read.app.clone(),
        }
    }

    /// Whether `read` is another selection than the one judged last, or `end` is one the
    /// system told (`at: None`): a guessed end (a scrollbar or window drag) reads an old
    /// selection again, which must not overwrite what was copied since.
    fn is_new(&self, end: SelectionEnd, read: &SelectionRead) -> bool {
        end.at.is_none() || lock(&self.seen).as_ref() != Some(&self.seen(read))
    }

    /// Remembers `read` as the selection judged last: copied, or skipped for a reason that
    /// holds as long as it stays selected.
    fn judged(&self, read: &SelectionRead) {
        *lock(&self.seen) = Some(self.seen(read));
    }

    /// Waits until `now` reaches `until` unless a newer end or the stop comes first (`true`).
    fn newer_before(&self, until: Instant, now: impl Fn() -> Instant) -> bool {
        let mut state = lock(&self.state);
        loop {
            if state.1 || state.0.is_some() {
                return true;
            }
            let left = until.saturating_duration_since(now());
            if left.is_zero() {
                return false;
            }
            // A time a test holds moves without waking this wait.
            #[cfg(test)]
            let left = left.min(Duration::from_millis(1));
            state = self
                .wake
                .wait_timeout(state, left)
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .0;
        }
    }

    fn stop(&self) {
        lock(&self.state).1 = true;
        self.wake.notify_one();
    }

    fn stopped(&self) -> bool {
        lock(&self.state).1
    }

    /// Waits for the next end, until `until` at most (`Ok(None)`); `Err` once stopped.
    fn next(&self, until: Option<Instant>) -> Result<Option<SelectionEnd>, Stopped> {
        let mut state = lock(&self.state);
        loop {
            if state.1 {
                return Err(Stopped);
            }
            if let Some(end) = state.0.take() {
                return Ok(Some(end));
            }
            state = match until {
                None => self
                    .wake
                    .wait(state)
                    .unwrap_or_else(|poisoned| poisoned.into_inner()),
                Some(until) => {
                    let Some(left) = until.checked_duration_since(Instant::now()) else {
                        return Ok(None);
                    };
                    self.wake
                        .wait_timeout(state, left)
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .0
                }
            };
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
            let (shared, pasteboard, reader) =
                (worker_shared.as_ref(), pasteboard.as_ref(), reader.as_ref());
            let mut awaited: Option<Press> = None;
            loop {
                let next = waiting.next(awaited.as_ref().map(|_| Instant::now() + PRESS_POLL));
                if let Some(press) = awaited.take() {
                    awaited = await_press(shared, pasteboard, reader, &waiting, press);
                }
                let end = match next {
                    Ok(Some(end)) => end,
                    Ok(None) => continue,
                    Err(Stopped) => break,
                };
                // A new gesture: a copy coming after it is told as the user's anyway.
                if awaited.take().is_some() {
                    end_press(shared, None);
                }
                let read = read_warm(shared, reader, &waiting, end);
                if waiting.stopped() {
                    break;
                }
                awaited = handle(shared, pasteboard, reader, &waiting, end, read);
                #[cfg(test)]
                waiting.handled.fetch_add(1, Ordering::SeqCst);
            }
            if awaited.is_some() {
                end_press(shared, None);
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
            log::info!("copy on select: stopped watching selections");
            return;
        }
        let ends = self.ends.clone();
        match self
            .source
            .watch(Box::new(move |gesture| ends.take(gesture)))
        {
            Ok(watch) => {
                self.watch = Some(watch);
                log::info!("copy on select: watching selections");
            }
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

/// Reads `end`; when no text is found in an app whose tree is being built, reads again at
/// `retry_at` (by `Shared::now`) until text is found, a newer end comes, or the app leaves the
/// front; then the last read.
fn read_warm(
    shared: &Shared,
    source: &dyn SelectionSource,
    ends: &Ends,
    end: SelectionEnd,
) -> Result<Option<Selected>> {
    let mut read = source.read(end);
    // Before `warming`, which tests wait for to move the time they hold.
    let missed = shared.now();
    let (Ok(None | Some(Selected::CanCopy(_))), Some((app, warming))) = (&read, source.warming())
    else {
        return read;
    };
    for attempt in 0.. {
        let Some(after) = retry_at(warming, attempt) else {
            break;
        };
        if ends.newer_before(missed + after, || shared.now()) {
            log::debug!("copy on select: no more tries, a newer selection came");
            break;
        }
        if source.warming().map(|(front, _)| front) != Some(app) {
            log::debug!("copy on select: no more tries, the app left the front");
            break;
        }
        read = source.read(end);
        let found = matches!(read, Ok(Some(Selected::Text(_))) | Err(_));
        log::debug!(
            "copy on select: try {} found {}",
            attempt + 1,
            if found { "an answer" } else { "no text" }
        );
        if found {
            return read;
        }
    }
    read
}

/// What the reading thread does with one read: an error is a missing permission. Nothing is
/// copied before the history has loaded, nor the selection judged last again. Logs the outcome
/// at debug, with the app and the text's length only. An app's pressed Copy whose copy is still
/// awaited, if one is.
fn handle(
    shared: &Shared,
    pasteboard: &dyn Pasteboard,
    source: &dyn SelectionSource,
    ends: &Ends,
    end: SelectionEnd,
    read: Result<Option<Selected>>,
) -> Option<Press> {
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
            return None;
        }
    };
    let Some(selected) = selected else {
        log::debug!("copy on select: nothing selected");
        return None;
    };
    if !shared.live.load(Ordering::SeqCst) {
        log::debug!("copy on select: skipped, the history has not loaded");
        return None;
    }
    let selected = match selected {
        Selected::Text(selected) => selected,
        Selected::CanCopy(offer) => {
            return copy_by_menu(shared, pasteboard, source, ends, end, &offer).unwrap_or_else(
                |error| {
                    end_press(shared, None);
                    log::error!("copy on select by the app's Copy failed: {error:#}");
                    None
                },
            );
        }
    };
    if !ends.is_new(end, &selected) {
        log::debug!("copy on select: skipped, the selection judged last again");
        return None;
    }
    match copy(shared, pasteboard, ends, &selected) {
        Ok(true) => ends.judged(&selected),
        Ok(false) => {}
        Err(error) => log::error!("copy on select failed: {error:#}"),
    }
    None
}

/// Writes `selected` as plain text when `decide` says so and records it, as one own write the
/// watcher leaves alone: in the history marked `Origin::Selection` with "Copied", or, when it
/// looks like a password, concealed and out of the history. Nothing is written or recorded
/// once the copier or the service stopped. Whether it was judged for good: written, or skipped
/// for a reason other than the clipboard's state, which may change.
fn copy(
    shared: &Shared,
    pasteboard: &dyn Pasteboard,
    ends: &Ends,
    selected: &SelectionRead,
) -> Result<bool> {
    let alive = || !ends.stopped() && shared.live.load(Ordering::SeqCst);
    let store = shared.store()?;
    let text = PasteboardContent::Text(selected.text.clone());
    let kind = content::kind_for(&text, "");
    let keep_out_of_history = {
        // Held until the write is remembered, so the watcher cannot take it for a copy.
        let mut own = lock(&shared.own_write);
        let count = pasteboard.change_count();
        let ours = own.last.is_some_and(|own| own.count == count);
        let read = read_clipboard(pasteboard, count)?;
        let empty = read == PasteboardRead::Empty && pasteboard.is_empty();
        let current = current(&read, empty, kind.as_ref(), &lock(&shared.history), ours);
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
        // Worded so the log's scrubbing, which blanks Debug values after ": ", keeps it.
        let outcome = match verdict {
            Verdict::Copy {
                keep_out_of_history,
            } => format!("copied (out of the history: {keep_out_of_history})"),
            Verdict::Skip(skip) => format!("skipped as {skip:?}"),
        };
        log::debug!(
            "copy on select: {outcome}, {:?} text from {} ({} chars)",
            selected.editability,
            selected
                .app
                .as_ref()
                .map_or_else(|| "an unknown app".into(), ToString::to_string),
            selected.text.chars().count(),
        );
        let keep_out_of_history = match verdict {
            Verdict::Copy {
                keep_out_of_history,
            } => keep_out_of_history,
            Verdict::Skip(skip) => return Ok(skip != Skip::ClipboardNotKept),
        };
        // Another copy came in meanwhile: it is the user's, never overwritten.
        if pasteboard.change_count() != count || !alive() {
            log::debug!("copy on select: skipped, the clipboard changed or the copier stopped");
            return Ok(false);
        }
        pasteboard.write(&text, &RichText::default(), keep_out_of_history)?;
        // More than our one change: a copy landed right after, which is the user's to record.
        if pasteboard.change_count() == count + 1 {
            own.last = Some(OwnWrite {
                count: count + 1,
                recorded: true,
            });
        }
        keep_out_of_history
    };
    record(shared, &store, ends, selected, keep_out_of_history)?;
    Ok(true)
}

/// The clipboard now, at change count `count`; what Toolcrab put back after its own paste is
/// the user's earlier copy, not a secret.
fn read_clipboard(pasteboard: &dyn Pasteboard, count: i64) -> Result<PasteboardRead> {
    Ok(match pasteboard.read()? {
        PasteboardRead::Concealed => pasteboard.put_back_content(count).map_or(
            PasteboardRead::Concealed,
            |(content, rich)| PasteboardRead::Content {
                content,
                source_app: None,
                rich,
            },
        ),
        read => read,
    })
}

/// Records `selected`, now on the clipboard: in the history marked `Origin::Selection` with
/// "Copied", or, `keep_out_of_history`, only the password notice. Nothing once the copier or
/// the service stopped.
fn record(
    shared: &Shared,
    store: &Store,
    ends: &Ends,
    selected: &SelectionRead,
    keep_out_of_history: bool,
) -> Result<()> {
    let alive = || !ends.stopped() && shared.live.load(Ordering::SeqCst);
    if keep_out_of_history {
        if shared.secret_settings().signal {
            lock(&shared.notifier).notice(password_skipped_notice());
        }
        return Ok(());
    }
    let Some(kind) = content::kind_for(&PasteboardContent::Text(selected.text.clone()), "") else {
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
        if !alive() {
            return Ok(());
        }
        let repeat = history.is_latest(&kind);
        let orphans = history.add_selection(entry);
        store.delete_files(&orphans);
        save(shared, store, &history)?;
        repeat
    };
    shared.notify();
    if !repeat {
        lock(&shared.notifier).notice(copied_notice(&kind));
    }
    Ok(())
}

/// An app's pressed Copy whose copy is awaited: what judges it and what undoes it.
struct Press {
    app: Option<AppId>,
    pid: Pid,
    editability: Editability,
    end: SelectionEnd,
    /// The change count right before the press.
    count: i64,
    /// Until when a change is judged as its copy (`Shared::press_awaited` agrees).
    until: Instant,
    /// `Ends::gestures` at the press.
    gestures: u64,
    /// Every type the clipboard held before, and what Toolcrab read of it (`None`: it was
    /// empty).
    earlier: PasteboardSnapshot,
    before: Option<(PasteboardContent, RichText)>,
}

/// Presses the app's own Copy (`offer`) for a selection Toolcrab cannot read, when the gesture
/// may (`gesture_may_press`), `may_press` allows it and what the clipboard holds can be put
/// back exactly (`Pasteboard::snapshot`, at most `SNAPSHOT_CAP`). A copy within `PRESS_WAIT`
/// is judged at once (`judge_change`); else the press is returned, awaited until
/// `PRESS_PENDING` (`await_press`). `own_write` is held only around change-count checks and
/// Toolcrab's own writes. Logs the outcome at debug.
fn copy_by_menu(
    shared: &Shared,
    pasteboard: &dyn Pasteboard,
    source: &dyn SelectionSource,
    ends: &Ends,
    end: SelectionEnd,
    offer: &CopyOffer,
) -> Result<Option<Press>> {
    let alive = || !ends.stopped() && shared.live.load(Ordering::SeqCst);
    let editability = select_copy::offered_editability(offer.focus);
    let note = |what: &str| {
        log::debug!(
            "copy on select: menu {what}, {editability:?} in {}",
            app_name(offer.app.as_ref())
        );
    };
    if let Some(why) = select_copy::gesture_may_press(end.window, ends.again(offer.pid, end)) {
        note(&format!("not pressed, the gesture is {why:?}"));
        return Ok(None);
    }
    let count = pasteboard.change_count();
    let ours = lock(&shared.own_write)
        .last
        .is_some_and(|own| own.count == count);
    let read = read_clipboard(pasteboard, count)?;
    let empty = read == PasteboardRead::Empty && pasteboard.is_empty();
    let kept = current(&read, empty, None, &lock(&shared.history), ours).kept;
    if let Some(skip) = select_copy::may_press(
        shared.select_switches(),
        &shared.select_rules(),
        &shared.app_rules(),
        offer.app.as_ref(),
        editability,
        kept,
    ) {
        note(&format!("not pressed, skipped as {skip:?}"));
        return Ok(None);
    }
    let before = match read {
        PasteboardRead::Content { content, rich, .. } => Some((content, rich)),
        _ if empty => None,
        _ => {
            note("not pressed, the clipboard could not be put back");
            return Ok(None);
        }
    };
    let Some(earlier) = pasteboard.snapshot(SNAPSHOT_CAP)? else {
        note("not pressed, the clipboard cannot be put back exactly");
        return Ok(None);
    };
    let until = shared.now() + PRESS_PENDING;
    {
        let mut own = lock(&shared.own_write);
        if pasteboard.change_count() != count || !alive() {
            note("not pressed, the clipboard changed or the copier stopped");
            return Ok(None);
        }
        own.press_until = Some(until);
    }
    let gestures = ends.gestures();
    let pressed = source.press_copy(offer);
    if !matches!(pressed, Ok(true)) {
        end_press(shared, None);
        note("not pressed, the app left the front");
        return pressed.map(|_| None);
    }
    ends.pressed(offer.pid, end);
    let press = Press {
        app: offer.app.clone(),
        pid: offer.pid,
        editability,
        end,
        count,
        until,
        gestures,
        earlier,
        before,
    };
    let deadline = shared.now() + PRESS_WAIT;
    while pasteboard.change_count() == count {
        if shared.now() >= deadline {
            note("pressed, nothing copied yet");
            return Ok(Some(press));
        }
        thread::sleep(PRESS_POLL);
    }
    judge_change(shared, pasteboard, source, ends, &press)?;
    Ok(None)
}

/// Checks an awaited `press` once: a change is judged (`judge_change`); without one it is
/// awaited further until its time is up. The press still awaited, if it is.
fn await_press(
    shared: &Shared,
    pasteboard: &dyn Pasteboard,
    source: &dyn SelectionSource,
    ends: &Ends,
    press: Press,
) -> Option<Press> {
    if pasteboard.change_count() == press.count {
        if shared.now() < press.until && !ends.stopped() {
            return Some(press);
        }
        end_press(shared, None);
        log::debug!("copy on select: menu pressed, nothing copied");
        return None;
    }
    if let Err(error) = judge_change(shared, pasteboard, source, ends, &press) {
        end_press(shared, None);
        log::error!("copy on select by the app's Copy failed: {error:#}");
    }
    None
}

/// Stops awaiting a press and, with `last`, remembers Toolcrab's own write with it.
fn end_press(shared: &Shared, last: Option<OwnWrite>) {
    let mut own = lock(&shared.own_write);
    own.press_until = None;
    if last.is_some() {
        own.last = last;
    }
}

/// Judges the clipboard change that came while `press` was awaited, once it settled: left
/// alone when Toolcrab or the user made it (`change_by`); kept when it is plain text (no files,
/// no image) `decide` copies, recorded as `record` does (a likely password is written again
/// concealed, as a selection copy is); anything else is undone with
/// `Pasteboard::restore_snapshot` while the clipboard still holds it.
fn judge_change(
    shared: &Shared,
    pasteboard: &dyn Pasteboard,
    source: &dyn SelectionSource,
    ends: &Ends,
    press: &Press,
) -> Result<()> {
    let alive = || !ends.stopped() && shared.live.load(Ordering::SeqCst);
    let note = |what: &str| {
        log::debug!(
            "copy on select: menu pressed, {what}, {:?} in {}",
            press.editability,
            app_name(press.app.as_ref())
        );
    };
    let mut signs = ChangeSigns {
        copy_key: source.copy_key_held(),
        gesture: ends.gestures() != press.gestures,
        other_app: source.front().is_some_and(|front| front != press.pid),
        ..ChangeSigns::default()
    };
    thread::sleep(PRESS_SETTLE);
    let copied = pasteboard.change_count();
    signs.toolcrab = lock(&shared.own_write)
        .last
        .is_some_and(|own| own.count == copied);
    let by = select_copy::change_by(signs);
    if by != ChangeBy::Press {
        end_press(shared, None);
        note(&format!("the change is {by:?}'s, left alone"));
        return Ok(());
    }
    let undo = |why: &str| -> Result<()> {
        let mut own = lock(&shared.own_write);
        own.press_until = None;
        let before = press.before.as_ref().map(|(content, rich)| (content, rich));
        if pasteboard.restore_snapshot(&press.earlier, before, copied)? {
            own.last = Some(OwnWrite {
                count: pasteboard.change_count(),
                recorded: true,
            });
            note(&format!("restored because {why}"));
        } else {
            note(&format!("not restored as the clipboard changed ({why})"));
        }
        Ok(())
    };
    let read = pasteboard.read()?;
    if pasteboard.change_count() != copied || !alive() {
        end_press(shared, None);
        note("left alone as the clipboard changed again or the copier stopped");
        return Ok(());
    }
    let Some(text) = select_copy::copied_text(&read) else {
        return undo("the app copied no plain text");
    };
    let selected = SelectionRead {
        text: text.to_owned(),
        app: press.app.clone(),
        editability: press.editability,
        blocks: Vec::new(),
    };
    if !ends.is_new(press.end, &selected) {
        return undo("it is the selection judged last again");
    }
    let same_text = press.before.as_ref().is_some_and(|(content, _)| {
        content::kind_for(content, "")
            .zip(content::kind_for(
                &PasteboardContent::Text(selected.text.clone()),
                "",
            ))
            .is_some_and(|(before, now)| before.same_content(&now))
    });
    let verdict = select_copy::decide(
        shared.select_switches(),
        &shared.select_rules(),
        &shared.app_rules(),
        &Selection {
            text: &selected.text,
            app: selected.app.as_ref(),
            editability: press.editability,
        },
        shared.secret_settings().mode,
        Current {
            same_text,
            kept: true,
        },
    );
    let keep_out_of_history = match verdict {
        Verdict::Skip(Skip::Same) => {
            end_press(
                shared,
                Some(OwnWrite {
                    count: copied,
                    recorded: true,
                }),
            );
            ends.judged(&selected);
            note("the clipboard held the same text");
            return Ok(());
        }
        Verdict::Skip(skip) => return undo(&format!("it is skipped as {skip:?}")),
        Verdict::Copy {
            keep_out_of_history,
        } => keep_out_of_history,
    };
    {
        let mut own = lock(&shared.own_write);
        own.press_until = None;
        own.last = Some(OwnWrite {
            count: copied,
            recorded: true,
        });
        if keep_out_of_history {
            let text = PasteboardContent::Text(selected.text.clone());
            pasteboard.write(&text, &RichText::default(), true)?;
            if pasteboard.change_count() == copied + 1 {
                own.last = Some(OwnWrite {
                    count: copied + 1,
                    recorded: true,
                });
            }
        }
    }
    ends.judged(&selected);
    note(&format!(
        "copied (out of the history: {keep_out_of_history}, {} chars)",
        selected.text.chars().count()
    ));
    record(
        shared,
        &shared.store()?,
        ends,
        &selected,
        keep_out_of_history,
    )
}

fn app_name(app: Option<&AppId>) -> String {
    app.map_or_else(|| "an unknown app".into(), ToString::to_string)
}

/// The clipboard as `decide` sees it. `empty`: it holds nothing at all (`Pasteboard::is_empty`),
/// unlike an `Empty` read of content Toolcrab cannot read, which is never overwritten;
/// `selection`: the selected text's kind (`None` when it is not stored); `ours`: Toolcrab wrote
/// what it holds, which is never lost.
fn current(
    read: &PasteboardRead,
    empty: bool,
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
            kept: ours || empty,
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
    use crate::test_support::{FakePasteboard, PATIENCE, excluded, text_from};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::{Duration, Instant};
    use toolcrab_core::notice::{Glance, Notice, Notifier};
    use toolcrab_core::testing::TempDir;
    use toolcrab_platform::{AppId, CopyFocus, Editability, FakeSelection, Pid};

    const POLL: Duration = Duration::from_millis(5);
    const TOKEN: &str = "ghp_aBcDeFgHiJkLmNoPqRsTuVwXyZ0123456789";

    fn end_at(x: f64) -> SelectionEnd {
        SelectionEnd {
            at: Some((x, 20.0)),
            ..SelectionEnd::default()
        }
    }

    /// Holds whoever `pass`es while it is held; counts who came.
    #[derive(Clone, Default)]
    struct Gate(Arc<(Mutex<(bool, usize)>, Condvar)>);

    impl Gate {
        fn hold(&self, held: bool) {
            self.0.0.lock().unwrap().0 = held;
            self.0.1.notify_all();
        }

        fn pass(&self) {
            let mut state = self.0.0.lock().unwrap();
            state.1 += 1;
            while state.0 {
                state = self.0.1.wait(state).unwrap();
            }
        }

        fn came(&self) -> usize {
            self.0.0.lock().unwrap().1
        }
    }

    /// A `FakeSelection` whose reads can fail, wait at a gate or answer `first` before what is
    /// selected, with a tree that may be `warming`.
    #[derive(Clone, Default)]
    struct Source {
        fake: FakeSelection,
        fail: Arc<AtomicBool>,
        gate: Gate,
        first: Arc<Mutex<Vec<Option<Selected>>>>,
        warming: Arc<Mutex<Option<(Pid, Duration)>>>,
        /// How often `warming` was asked: after each read, and before each retry.
        warming_asked: Arc<AtomicUsize>,
    }

    impl Source {
        fn hold(&self, held: bool) {
            self.gate.hold(held);
        }
    }

    /// The copier's pasteboard: its reads wait at `gate`, and `after_write` is copied (by the
    /// user) right after each of its writes.
    struct Board {
        fake: FakePasteboard,
        gate: Gate,
        after_write: Option<&'static str>,
        /// Copied by the user right before each read, in turn (`None`: no copy).
        before_reads: Mutex<Vec<Option<&'static str>>>,
    }

    impl Board {
        fn new(fake: &FakePasteboard, gate: Gate, after_write: Option<&'static str>) -> Self {
            Self {
                fake: fake.clone(),
                gate,
                after_write,
                before_reads: Mutex::default(),
            }
        }
    }

    impl Pasteboard for Board {
        fn change_count(&self) -> i64 {
            self.fake.change_count()
        }

        fn read(&self) -> Result<PasteboardRead> {
            self.gate.pass();
            let mut before = self.before_reads.lock().unwrap();
            if !before.is_empty()
                && let Some(text) = before.remove(0)
            {
                self.fake.copy_text(text);
            }
            self.fake.read()
        }

        fn clear(&self) -> Result<()> {
            self.fake.clear()
        }

        fn put_back(&self, content: &PasteboardContent, rich: &RichText) -> Result<()> {
            self.fake.put_back(content, rich)
        }

        fn is_empty(&self) -> bool {
            self.fake.is_empty()
        }

        fn write(
            &self,
            content: &PasteboardContent,
            rich: &RichText,
            concealed: bool,
        ) -> Result<()> {
            self.fake.write(content, rich, concealed)?;
            if let Some(text) = self.after_write {
                self.fake.copy_text(text);
            }
            Ok(())
        }

        fn put_back_content(&self, count: i64) -> Option<(PasteboardContent, RichText)> {
            self.fake.put_back_content(count)
        }

        fn snapshot(&self, cap: usize) -> Result<Option<PasteboardSnapshot>> {
            self.fake.snapshot(cap)
        }

        fn write_snapshot(&self, snapshot: &PasteboardSnapshot, concealed: bool) -> Result<()> {
            self.fake.write_snapshot(snapshot, concealed)
        }

        fn restore_snapshot(
            &self,
            earlier: &PasteboardSnapshot,
            readable: Option<(&PasteboardContent, &RichText)>,
            count: i64,
        ) -> Result<bool> {
            self.fake.restore_snapshot(earlier, readable, count)
        }
    }

    impl SelectionSource for Source {
        fn watch(
            &self,
            on_gesture: Box<dyn Fn(SelectionGesture) + Send>,
        ) -> Result<Box<dyn SelectionWatch>> {
            self.fake.watch(on_gesture)
        }

        fn read(&self, end: SelectionEnd) -> Result<Option<Selected>> {
            let read = self.fake.read(end)?;
            self.gate.pass();
            if self.fail.load(Ordering::SeqCst) {
                anyhow::bail!("not allowed");
            }
            let mut first = self.first.lock().unwrap();
            Ok(if first.is_empty() {
                read
            } else {
                first.remove(0)
            })
        }

        fn warming(&self) -> Option<(Pid, Duration)> {
            self.warming_asked.fetch_add(1, Ordering::SeqCst);
            *self.warming.lock().unwrap()
        }

        fn press_copy(&self, offer: &CopyOffer) -> Result<bool> {
            self.fake.press_copy(offer)
        }

        fn copy_key_held(&self) -> bool {
            self.fake.copy_key_held()
        }

        fn front(&self) -> Option<Pid> {
            self.fake.front()
        }
    }

    /// A running service on a fake pasteboard with a copier on a fake selection.
    struct Rig {
        _real_time: RealTime,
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
                _real_time: RealTime(shared.clone()),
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
                blocks: Vec::new(),
            }));
        }

        /// Replaces the copier with one that writes through `board`.
        fn copy_through(&mut self, board: Board) {
            self.copier = SelectionCopier::start(
                Box::new(self.source.clone()),
                Box::new(board),
                self.shared.clone(),
            );
            self.copier.set_watching(true);
        }

        /// Ends a selection gesture; false without a live watch.
        fn end(&self) -> bool {
            self.source.fake.end(end_at(10.0))
        }

        /// Ends a gesture and waits until it was dealt with (a press may still be awaited),
        /// then until the watcher saw the clipboard as it is.
        fn end_and_settle(&self) {
            let handled = self.handled();
            assert!(self.end(), "watching");
            assert!(wait(|| self.handled() > handled), "dealt with");
            self.watcher_saw();
        }

        /// Waits until the watcher dealt with what the clipboard holds now (recorded it or
        /// left it alone).
        fn watcher_saw(&self) {
            assert!(self.pasteboard.wait_poll(), "the watcher polled");
        }

        /// Holds the copier's time (`Shared::now`) at the real time now, and returns it.
        fn hold_now(&self) -> Instant {
            let at = Instant::now();
            self.shared.hold_time(Some(at));
            at
        }

        /// How many ends the copier dealt with.
        fn handled(&self) -> u64 {
            self.copier.ends.handled.load(Ordering::SeqCst)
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

    /// Gives the real time back when dropped: a held time keeps a copier waiting for a press.
    struct RealTime(Arc<Shared>);

    impl Drop for RealTime {
        fn drop(&mut self) {
            self.0.hold_time(None);
        }
    }

    /// Waits (`PATIENCE` at most) for `done`.
    fn wait(done: impl Fn() -> bool) -> bool {
        let deadline = Instant::now() + PATIENCE;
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
            rig.watcher_saw();
            let entries = rig.shared.entries().len();
            rig.select("hello world", "com.apple.Safari", Editability::ReadOnly);
            rig.end_and_settle();
            assert!(rig.writes().is_empty(), "{name}");
            assert_eq!(rig.pasteboard.current(), read, "{name}");
            assert_eq!(rig.shared.entries().len(), entries, "{name}");
        }
    }

    #[test]
    fn what_toolcrab_put_back_after_a_paste_is_replaced_only_while_the_history_keeps_it() {
        let earlier = PasteboardContent::Text("the user's earlier copy".into());
        let never = "com.agilebits.onepassword7";
        // (name, the earlier copy's app, a foreign concealed copy after the put-back, copied)
        let cases = [
            ("kept", "com.apple.Notes", false, true),
            ("never app", never, false, false),
            ("password after", "com.apple.Notes", true, false),
        ];
        for (index, (name, app, password_after, copied)) in cases.into_iter().enumerate() {
            let rig = Rig::new(&format!("select-put-back-{index}"), ON);
            rig.shared
                .set_app_rules([(AppId::parse(never), AppRule::Never)].into());
            rig.pasteboard
                .copy(text_from("the user's earlier copy", app));
            rig.watcher_saw();
            // A pasted dictation: its own concealed copy, then the earlier copy put back.
            rig.pasteboard.copy(PasteboardRead::Concealed);
            rig.pasteboard
                .put_back(&earlier, &RichText::default())
                .unwrap();
            if password_after {
                rig.pasteboard.copy(PasteboardRead::Concealed);
            }
            rig.watcher_saw();
            let writes = rig.writes().len();
            rig.select("hello world", "com.apple.Safari", Editability::ReadOnly);
            rig.end_and_settle();
            let copies = &rig.writes()[writes..];
            assert_eq!(copies.len(), usize::from(copied), "{name}");
            if copied {
                assert_eq!(copies[0], written("hello world", false), "{name}");
            } else {
                assert_eq!(
                    rig.pasteboard.current(),
                    PasteboardRead::Concealed,
                    "{name}"
                );
            }
        }
    }

    #[test]
    fn a_put_back_reads_as_the_earlier_copy_with_its_formatting_only_while_it_is_there() {
        let board = crate::test_support::FakePasteboard::new();
        let earlier = PasteboardContent::Text("earlier".into());
        let rich = RichText {
            rtf: Some(b"{\\rtf1 \\b earlier}".to_vec()),
            html: Some(b"<b>earlier</b>".to_vec()),
        };
        board.put_back(&earlier, &rich).unwrap();
        let count = board.change_count();
        assert_eq!(
            read_clipboard(&board, count).unwrap(),
            PasteboardRead::Content {
                content: earlier.clone(),
                source_app: None,
                rich: rich.clone(),
            }
        );
        assert_eq!(
            read_clipboard(&board, count - 1).unwrap(),
            PasteboardRead::Concealed,
            "a count before the put-back"
        );
        board.copy(PasteboardRead::Concealed);
        assert_eq!(
            read_clipboard(&board, board.change_count()).unwrap(),
            PasteboardRead::Concealed,
            "another app's secret copy since"
        );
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
        assert!(wait(|| rig.handled() == 2), "the first end and the newest");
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

    fn texts(entries: &[Entry]) -> Vec<(String, Option<Origin>)> {
        entries
            .iter()
            .map(|entry| match &entry.kind {
                EntryKind::Text { text } => (text.clone(), entry.origin),
                other => (format!("{other:?}"), entry.origin),
            })
            .collect()
    }

    #[test]
    fn content_that_cannot_be_read_is_never_overwritten_but_an_empty_clipboard_is() {
        let rig = Rig::new("select-unreadable", ON);
        rig.pasteboard.copy_unreadable();
        rig.watcher_saw();
        rig.select("hello world", "com.apple.Safari", Editability::ReadOnly);
        rig.end_and_settle();
        assert!(rig.writes().is_empty(), "a photo or a Figma layer stays");
        assert!(!rig.pasteboard.is_empty());
        assert!(rig.shared.entries().is_empty());

        rig.pasteboard.copy(PasteboardRead::Empty);
        rig.watcher_saw();
        rig.select("other words", "com.apple.Safari", Editability::ReadOnly);
        rig.end_and_settle();
        assert_eq!(
            rig.writes(),
            [written("other words", false)],
            "nothing to lose"
        );
    }

    #[test]
    fn an_old_selection_read_again_by_a_later_gesture_is_not_copied_again() {
        let rig = Rig::new("select-again", ON);
        let safari = "com.apple.Safari";
        rig.select("foo bar", safari, Editability::ReadOnly);
        rig.end_and_settle();
        assert_eq!(rig.writes().len(), 1);
        rig.pasteboard.copy_text("https://example.com/link");
        assert!(wait(|| rig.shared.entries().len() == 2), "the link is kept");

        // A scrollbar, tab or window drag reads the same selection again.
        rig.end_and_settle();
        rig.end_and_settle();
        assert_eq!(rig.writes().len(), 1, "the link is not overwritten");
        assert_eq!(
            rig.pasteboard.current(),
            crate::test_support::content(PasteboardContent::Text(
                "https://example.com/link".into()
            ))
        );

        rig.select("foo bar", "com.apple.Notes", Editability::ReadOnly);
        rig.end_and_settle();
        assert_eq!(rig.writes().len(), 2, "the same text in another app");
        rig.select("baz qux", "com.apple.Notes", Editability::ReadOnly);
        rig.end_and_settle();
        assert_eq!(rig.writes().len(), 3, "another text");

        rig.pasteboard.copy_text("a later copy");
        rig.watcher_saw();
        rig.source.fake.select(None);
        rig.end_and_settle();
        rig.select("baz qux", "com.apple.Notes", Editability::ReadOnly);
        rig.end_and_settle();
        assert_eq!(rig.writes().len(), 3, "a read of nothing forgets nothing");
    }

    #[test]
    fn the_same_selection_after_a_click_is_copied_again() {
        let rig = Rig::new("select-click", ON);
        rig.select("foo bar", "com.apple.Safari", Editability::ReadOnly);
        rig.end_and_settle();
        rig.pasteboard.copy_text("something else");
        rig.watcher_saw();
        // The click deselects without a read; the same words are selected again later.
        assert!(rig.source.fake.click());
        rig.end_and_settle();
        assert_eq!(
            rig.writes(),
            [written("foo bar", false), written("foo bar", false)]
        );
        assert_eq!(rig.source.fake.reads().len(), 2, "a click reads nothing");
    }

    #[test]
    fn a_selection_the_system_told_is_copied_even_when_it_is_the_same() {
        let rig = Rig::new("select-told", ON);
        let told = SelectionEnd::default();
        rig.select("foo bar", "com.apple.Safari", Editability::ReadOnly);
        for copies in 1..=2 {
            let reads = rig.source.fake.reads().len();
            assert!(rig.source.fake.end(told));
            assert!(wait(|| rig.source.fake.reads().len() > reads));
            assert!(wait(|| rig.writes().len() == copies), "copy {copies}");
            rig.pasteboard.copy_text("another copy");
            rig.watcher_saw();
        }
    }

    #[test]
    fn a_selection_seen_before_the_watch_stopped_is_copied_after_it_starts_again() {
        let mut rig = Rig::new("select-restart", ON);
        rig.select("foo bar", "com.apple.Safari", Editability::ReadOnly);
        rig.end_and_settle();
        rig.pasteboard.copy_text("a later copy");
        rig.watcher_saw();
        rig.copier.set_watching(false);
        rig.copier.set_watching(true);
        rig.end_and_settle();
        assert_eq!(rig.writes().len(), 2);
    }

    #[test]
    fn a_copy_landing_right_after_the_write_is_recorded_as_the_users() {
        let mut rig = Rig::new("select-race", ON);
        rig.copy_through(Board::new(
            &rig.pasteboard,
            Gate::default(),
            Some("the user's copy"),
        ));
        rig.select("hello world", "com.apple.Safari", Editability::ReadOnly);
        rig.end_and_settle();
        assert!(wait(|| rig.shared.entries().len() == 2));
        let mut entries = texts(&rig.shared.entries());
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            entries,
            [
                ("hello world".into(), Some(Origin::Selection)),
                ("the user's copy".into(), None),
            ]
        );
    }

    #[test]
    fn stopping_during_a_copy_never_writes_records_or_saves() {
        let mut rig = Rig::new("select-stop", ON);
        rig.pasteboard.copy_text("the user's copy");
        assert!(wait(|| rig.shared.entries().len() == 1));
        let gate = Gate::default();
        rig.copy_through(Board::new(&rig.pasteboard, gate.clone(), None));
        gate.hold(true);
        rig.select("hello world", "com.apple.Safari", Editability::ReadOnly);
        assert!(rig.end());
        assert!(wait(|| gate.came() == 1), "the copy reads the clipboard");
        let Rig {
            copier,
            _service: service,
            pasteboard,
            _dir: dir,
            ..
        } = rig;
        let ends = copier.ends.clone();
        drop(copier);
        // Its stop waits for `own_write`, which the copy holds at the gate.
        let stopping = std::thread::spawn(move || drop(service));
        gate.hold(false);
        stopping.join().unwrap();
        assert!(
            wait(|| ends.handled.load(Ordering::SeqCst) == 1),
            "dealt with"
        );
        assert!(pasteboard.writes().is_empty());
        let saved = std::fs::read_to_string(dir.join("history.json")).unwrap();
        assert!(saved.contains("the user's copy"), "the history is whole");
        assert!(!saved.contains("hello world"));
    }

    #[test]
    fn retries_follow_a_tree_switched_on_up_to_its_window_and_their_count() {
        let window = WARMING_FOR;
        let ms = Duration::from_millis;
        for warming in [Duration::ZERO, ms(1), window / 2, window] {
            let tries: Vec<_> = (0..)
                .map_while(|attempt| retry_at(warming, attempt))
                .collect();
            assert_eq!(tries, RETRIES, "{warming:?}");
        }
        for warming in [window + ms(1), window * 2, Duration::MAX] {
            assert_eq!(retry_at(warming, 0), None, "{warming:?}: built by now");
        }
        assert_eq!(retry_at(Duration::ZERO, 0), Some(ms(300)), "the first");
        assert_eq!(retry_at(Duration::ZERO, 3), Some(ms(2500)), "the last");
        assert_eq!(retry_at(Duration::ZERO, 4), None, "no more");
        assert_eq!(retry_at(Duration::ZERO, usize::MAX), None);
        assert!(
            RETRIES.windows(2).all(|pair| pair[0] < pair[1]),
            "later each time"
        );
    }

    fn warming(rig: &Rig, pid: u32) {
        *rig.source.warming.lock().unwrap() = Some((Pid(pid), Duration::ZERO));
    }

    impl Rig {
        /// With the time held at `hold_now`, ends a gesture whose first read finds nothing in
        /// the app `pid` whose tree is being built, and waits until the retries are due by the
        /// held time. The time held.
        fn end_with_an_empty_read(&self, pid: u32) -> Instant {
            let at = self.hold_now();
            warming(self, pid);
            self.select("hello world", "com.google.Chrome", Editability::ReadOnly);
            self.source.first.lock().unwrap().push(None);
            let asked = self.source.warming_asked.load(Ordering::SeqCst);
            assert!(self.end(), "watching");
            assert!(
                wait(|| self.source.warming_asked.load(Ordering::SeqCst) > asked),
                "read, then the tree asked"
            );
            at
        }
    }

    #[test]
    fn a_selection_found_on_a_retry_while_the_tree_is_built_is_copied_once() {
        let rig = Rig::new("select-retry", ON);
        let at = rig.end_with_an_empty_read(7);
        assert_eq!(rig.source.fake.reads().len(), 1);
        rig.shared.hold_time(Some(at + RETRIES[0]));
        assert!(wait(|| rig.handled() == 1), "dealt with");
        assert_eq!(
            rig.writes(),
            [written("hello world", false)],
            "copied on a retry"
        );
        rig.shared.hold_time(Some(at + RETRIES[3]));
        rig.watcher_saw();
        assert_eq!(rig.writes(), [written("hello world", false)], "once");
        assert_eq!(
            rig.source.fake.reads(),
            [end_at(10.0); 2],
            "no try after the find"
        );
    }

    #[test]
    fn every_retry_finding_nothing_ends_after_the_last_one() {
        let rig = Rig::new("select-retry-all", ON);
        rig.source
            .first
            .lock()
            .unwrap()
            .extend([None, None, None, None]);
        let at = rig.end_with_an_empty_read(7);
        rig.shared.hold_time(Some(at + RETRIES[3]));
        assert!(wait(|| rig.handled() == 1), "dealt with");
        assert_eq!(
            rig.source.fake.reads().len(),
            1 + RETRIES.len(),
            "the read and each retry"
        );
        assert!(rig.writes().is_empty());
    }

    #[test]
    fn nothing_found_where_no_tree_is_being_built_is_never_read_again() {
        let rig = Rig::new("select-no-retry", ON);
        rig.hold_now();
        rig.select("hello world", "com.apple.Safari", Editability::ReadOnly);
        rig.source.first.lock().unwrap().push(None);
        rig.end_and_settle();
        *rig.source.warming.lock().unwrap() =
            Some((Pid(7), WARMING_FOR + Duration::from_millis(1)));
        rig.source.first.lock().unwrap().push(None);
        rig.end_and_settle();
        assert_eq!(rig.source.fake.reads().len(), 2, "one read each");
        assert!(rig.writes().is_empty());
    }

    #[test]
    fn a_newer_selection_during_the_retries_wins() {
        let rig = Rig::new("select-retry-newer", ON);
        rig.end_with_an_empty_read(7);
        assert!(rig.source.fake.end(end_at(2.0)));
        assert!(wait(|| rig.handled() == 2), "both dealt with");
        assert_eq!(rig.source.fake.reads(), [end_at(10.0), end_at(2.0)]);
        assert_eq!(rig.writes(), [written("hello world", false)]);
    }

    #[test]
    fn the_retries_stop_when_the_app_leaves_the_front() {
        let rig = Rig::new("select-retry-left", ON);
        let at = rig.end_with_an_empty_read(7);
        warming(&rig, 8);
        rig.shared.hold_time(Some(at + RETRIES[0]));
        assert!(wait(|| rig.handled() == 1), "dealt with");
        assert_eq!(rig.source.fake.reads().len(), 1, "another app is in front");
        assert!(rig.writes().is_empty());
        *rig.source.warming.lock().unwrap() = None;
        rig.end_and_settle();
        assert_eq!(rig.writes().len(), 1, "the next selection reads as usual");
    }

    #[test]
    fn a_selection_skipped_while_the_clipboard_was_not_kept_is_copied_when_read_again() {
        let rig = Rig::new("select-not-kept-again", ON);
        rig.pasteboard.copy(PasteboardRead::Concealed);
        rig.watcher_saw();
        rig.select("hello world", "com.apple.Safari", Editability::ReadOnly);
        rig.end_and_settle();
        assert!(rig.writes().is_empty(), "a foreign concealed copy stays");
        rig.pasteboard.copy_text("the user's copy");
        assert!(wait(|| rig.shared.entries().len() == 1), "kept now");
        rig.end_and_settle();
        assert_eq!(rig.writes(), [written("hello world", false)]);
    }

    #[test]
    fn a_selection_skipped_as_the_clipboard_changed_meanwhile_is_copied_when_read_again() {
        let mut rig = Rig::new("select-changed-again", ON);
        let gate = Gate::default();
        rig.copy_through(Board::new(&rig.pasteboard, gate.clone(), None));
        gate.hold(true);
        rig.select("hello world", "com.apple.Safari", Editability::ReadOnly);
        assert!(rig.end());
        assert!(wait(|| gate.came() == 1));
        rig.pasteboard.copy_text("the user's copy");
        gate.hold(false);
        assert!(
            wait(|| rig.shared.entries().len() == 1),
            "the user's copy is kept"
        );
        assert!(wait(|| rig.handled() == 1), "dealt with");
        assert!(rig.writes().is_empty(), "never over the user's copy");
        rig.end_and_settle();
        assert_eq!(rig.writes(), [written("hello world", false)]);
    }

    #[test]
    fn a_selection_skipped_for_a_lasting_reason_is_not_judged_again() {
        let rig = Rig::new("select-lasting", ON);
        rig.select("some words", "com.apple.TextEdit", Editability::Editable);
        rig.end_and_settle();
        assert!(rig.writes().is_empty(), "a field");
        rig.shared.set_select_switches(SelectSwitches {
            fields_everywhere: true,
            ..ON
        });
        rig.end_and_settle();
        assert!(rig.writes().is_empty(), "the same selection read again");
        assert!(rig.source.fake.click());
        rig.end_and_settle();
        assert_eq!(
            rig.writes(),
            [written("some words", false)],
            "after a click"
        );
    }

    #[test]
    fn nothing_is_copied_before_the_history_has_loaded() {
        let dir = test_dir("select-startup");
        let pasteboard = FakePasteboard::new();
        let shared = Arc::new(Shared::default());
        shared.set_select_switches(ON);
        let (load, loading) = std::sync::mpsc::channel::<()>();
        let _service = ClipboardService::start(
            Box::new(pasteboard.clone()),
            dir.to_path_buf(),
            POLL,
            shared.clone(),
            move |_| {
                let _ = loading.recv();
                Ok(())
            },
        );
        let source = Source::default();
        let mut copier = SelectionCopier::start(
            Box::new(source.clone()),
            Box::new(pasteboard.clone()),
            shared.clone(),
        );
        copier.set_watching(true);
        source.fake.select(Some(SelectionRead {
            text: "hello world".into(),
            app: Some(AppId::parse("com.apple.Safari")),
            editability: Editability::ReadOnly,
            blocks: Vec::new(),
        }));
        assert!(source.fake.end(end_at(1.0)));
        assert!(wait(|| copier.ends.handled.load(Ordering::SeqCst) == 1));
        assert!(pasteboard.writes().is_empty(), "not loaded yet");
        load.send(()).unwrap();
        assert!(wait(|| shared.live.load(Ordering::SeqCst)));
        assert!(source.fake.end(end_at(2.0)));
        assert!(
            wait(|| pasteboard.writes().len() == 1),
            "the same selection"
        );
        drop(copier);
    }

    const CHAT: &str = "ru.keepcoder.Telegram";

    /// The chat app's Copy, offered with the focus on `focus`.
    fn offer(focus: CopyFocus) -> CopyOffer {
        CopyOffer {
            app: Some(AppId::parse(CHAT)),
            pid: Pid(42),
            focus,
        }
    }

    /// Focus in the chat's empty message field, the selection in its messages.
    fn in_messages() -> CopyOffer {
        offer(CopyFocus::EmptyField)
    }

    fn plain_text(text: &str) -> PasteboardRead {
        crate::test_support::content(PasteboardContent::Text(text.into()))
    }

    impl Rig {
        /// The app offers its Copy, which copies `copied` when pressed (`None`: nothing).
        fn offer(&self, offer: CopyOffer, copied: Option<PasteboardRead>) {
            let board = self.pasteboard.clone();
            self.source.fake.offer_copy(offer, move || {
                if let Some(read) = &copied {
                    board.copy(read.clone());
                }
            });
        }

        /// The user's own copy, once the watcher recorded it.
        fn user_copy(&self, text: &str) {
            let entries = self.shared.entries().len();
            self.pasteboard.copy_text(text);
            assert!(wait(|| self.shared.entries().len() == entries + 1));
            assert!(wait(|| self.notice_kinds().len() == entries + 1));
        }

        /// What `put_back` left on the clipboard: concealed, the earlier copy behind it.
        fn put_back_now(&self) -> Option<PasteboardContent> {
            let behind = || {
                self.pasteboard
                    .put_back_content(self.pasteboard.change_count())
                    .map(|(content, _)| content)
            };
            // The fake conceals the clipboard first and names what is behind it next.
            assert!(wait(|| {
                self.pasteboard.current() == PasteboardRead::Concealed && behind().is_some()
            }));
            behind()
        }
    }

    #[test]
    fn the_apps_own_copy_is_kept_and_recorded_once_as_a_selection() {
        let rig = Rig::new("menu-kept", ON);
        rig.user_copy("the user's copy");
        rig.offer(in_messages(), Some(plain_text("chat words")));
        let before = rig.changes.load(Ordering::SeqCst);
        rig.end_and_settle();
        assert_eq!(rig.source.fake.presses(), 1);
        assert_eq!(
            rig.pasteboard.current(),
            plain_text("chat words"),
            "the app's copy"
        );
        assert!(rig.writes().is_empty(), "Toolcrab wrote nothing");
        let entries = rig.shared.entries();
        assert_eq!(
            texts(&entries),
            [
                ("chat words".into(), Some(Origin::Selection)),
                ("the user's copy".into(), None),
            ],
            "recorded once, never again as a plain copy"
        );
        assert_eq!(entries[0].source_app, Some(AppId::parse(CHAT)));
        assert_eq!(rig.notice_kinds(), [COPIED_NOTICE, COPIED_NOTICE]);
        assert_eq!(rig.changes.load(Ordering::SeqCst), before + 1);
        rig.pasteboard.copy_text("a later copy");
        assert!(
            wait(|| rig.shared.entries().len() == 3),
            "the next copy is the user's"
        );
        assert_eq!(rig.shared.entries()[0].origin, None);
    }

    #[test]
    fn copy_is_never_pressed_where_a_read_would_not_be_copied() {
        let never = "com.agilebits.onepassword7";
        let cases: [(&str, CopyOffer, Option<PasteboardRead>); 6] = [
            ("not kept", in_messages(), Some(PasteboardRead::Concealed)),
            (
                "a never app's",
                in_messages(),
                Some(text_from("from a vault", never)),
            ),
            ("unreadable", in_messages(), None),
            ("the focus may hold it", offer(CopyFocus::Field), None),
            ("a window", offer(CopyFocus::Window), None),
            (
                "Toolcrab",
                CopyOffer {
                    app: Some(AppId::parse("org.toolcrab.Toolcrab")),
                    ..in_messages()
                },
                None,
            ),
        ];
        for (index, (name, offered, held)) in cases.into_iter().enumerate() {
            let rig = Rig::new(&format!("menu-no-press-{index}"), ON);
            rig.shared
                .set_app_rules([(AppId::parse(never), AppRule::Never)].into());
            match held {
                Some(read) => rig.pasteboard.copy(read),
                None if name == "unreadable" => rig.pasteboard.copy_unreadable(),
                None => rig.pasteboard.copy_text("the user's copy"),
            }
            rig.watcher_saw();
            let held = rig.pasteboard.current();
            rig.offer(offered, Some(plain_text("chat words")));
            rig.end_and_settle();
            assert_eq!(rig.source.fake.presses(), 0, "{name}");
            assert_eq!(rig.pasteboard.current(), held, "{name}");
        }
        let chat = || AppId::parse(CHAT);
        for (name, select, clip) in [
            ("app off", Some(SelectAppRule::Off), None),
            ("clipboard never", None, Some(AppRule::Never)),
        ] {
            let rig = Rig::new(&format!("menu-no-press-{name}"), ON);
            rig.shared
                .set_select_rules(select.map(|rule| (chat(), rule)).into_iter().collect());
            rig.shared
                .set_app_rules(clip.map(|rule| (chat(), rule)).into_iter().collect());
            rig.offer(in_messages(), Some(plain_text("chat words")));
            rig.end_and_settle();
            assert_eq!(rig.source.fake.presses(), 0, "{name}");
        }
    }

    #[test]
    fn a_press_that_copies_nothing_changes_nothing() {
        let rig = Rig::new("menu-nothing", ON);
        rig.user_copy("the user's copy");
        rig.offer(in_messages(), None);
        rig.end_and_settle();
        assert_eq!(rig.source.fake.presses(), 1);
        assert_eq!(rig.pasteboard.current(), plain_text("the user's copy"));
        assert!(rig.writes().is_empty());
        assert_eq!(rig.shared.entries().len(), 1);
        assert_eq!(rig.notice_kinds(), [COPIED_NOTICE]);
    }

    #[test]
    fn what_is_not_plain_text_is_undone_without_a_trace() {
        let file =
            crate::test_support::content(PasteboardContent::Files(vec!["/etc/hosts".into()]));
        let image = crate::test_support::content(PasteboardContent::Image(vec![1, 2, 3]));
        let copies = [
            ("files", file),
            ("image", image),
            ("concealed", PasteboardRead::Concealed),
            ("transient", PasteboardRead::Transient),
            ("empty", PasteboardRead::Empty),
        ];
        for (index, (name, copied)) in copies.into_iter().enumerate() {
            let rig = Rig::new(&format!("menu-undone-{index}"), ON);
            rig.user_copy("the user's copy");
            rig.offer(in_messages(), Some(copied));
            rig.end_and_settle();
            assert_eq!(
                rig.put_back_now(),
                Some(PasteboardContent::Text("the user's copy".into())),
                "{name}"
            );
            assert_eq!(rig.shared.entries().len(), 1, "{name}");
            assert_eq!(rig.notice_kinds(), [COPIED_NOTICE], "{name}");
        }
    }

    #[test]
    fn an_empty_clipboard_is_emptied_again() {
        let rig = Rig::new("menu-empty", ON);
        assert!(rig.pasteboard.is_empty());
        rig.offer(
            in_messages(),
            Some(crate::test_support::content(PasteboardContent::Files(
                vec!["/etc/hosts".into()],
            ))),
        );
        rig.end_and_settle();
        assert_eq!(rig.source.fake.presses(), 1);
        assert!(rig.pasteboard.is_empty());
        assert!(rig.writes().is_empty());
        assert!(rig.shared.entries().is_empty());
    }

    #[test]
    fn blank_short_or_long_copies_are_undone() {
        let rig = Rig::new("menu-lengths", ON);
        rig.user_copy("the user's copy");
        let long = "a".repeat(MAX_TEXT_CHARS + 1);
        for text in ["  \n", "a", long.as_str()] {
            rig.offer(in_messages(), Some(plain_text(text)));
            rig.end_and_settle();
            assert_eq!(
                rig.put_back_now(),
                Some(PasteboardContent::Text("the user's copy".into())),
                "{} chars",
                text.len()
            );
        }
        assert_eq!(
            rig.source.fake.presses(),
            3,
            "what was put back is pressed over"
        );
        assert_eq!(rig.shared.entries().len(), 1);
        assert_eq!(rig.notice_kinds(), [COPIED_NOTICE]);
    }

    #[test]
    fn an_old_selection_copied_again_by_a_later_drag_is_undone() {
        let rig = Rig::new("menu-stale", ON);
        rig.user_copy("the user's copy");
        rig.offer(in_messages(), Some(plain_text("chat words")));
        rig.end_and_settle();
        assert_eq!(rig.shared.entries().len(), 2);
        rig.user_copy("https://example.com/link");
        // A scrollbar drag presses Copy again over the same selection.
        rig.end_and_settle();
        assert_eq!(
            rig.put_back_now(),
            Some(PasteboardContent::Text("https://example.com/link".into()))
        );
        assert_eq!(rig.shared.entries().len(), 3);
        assert_eq!(rig.notice_kinds().len(), 3, "no notice for the undo");
        // After a click the same words count as selected anew.
        assert!(rig.source.fake.click());
        rig.end_and_settle();
        assert_eq!(rig.pasteboard.current(), plain_text("chat words"));
        assert_eq!(
            texts(&rig.shared.entries())[0],
            ("chat words".into(), Some(Origin::Selection))
        );
        assert_eq!(rig.notice_kinds().len(), 4);
    }

    #[test]
    fn the_same_text_as_the_clipboard_held_is_left_as_it_is() {
        let rig = Rig::new("menu-same", ON);
        rig.user_copy("chat words");
        rig.offer(in_messages(), Some(plain_text("chat words")));
        rig.end_and_settle();
        assert_eq!(rig.source.fake.presses(), 1);
        assert_eq!(rig.pasteboard.current(), plain_text("chat words"));
        assert!(rig.writes().is_empty(), "nothing put back");
        assert_eq!(rig.shared.entries().len(), 1);
        assert_eq!(rig.notice_kinds(), [COPIED_NOTICE]);
    }

    #[test]
    fn a_copy_by_the_user_after_the_press_is_never_touched() {
        let mut rig = Rig::new("menu-user-after", ON);
        rig.user_copy("the user's copy");
        let board = Board::new(&rig.pasteboard, Gate::default(), None);
        // The first read is before the press; the user copies right before the second.
        *board.before_reads.lock().unwrap() = vec![None, Some("the user's late copy")];
        rig.copy_through(board);
        let file =
            crate::test_support::content(PasteboardContent::Files(vec!["/etc/hosts".into()]));
        rig.offer(in_messages(), Some(file));
        rig.end_and_settle();
        assert_eq!(rig.source.fake.presses(), 1);
        assert_eq!(rig.pasteboard.current(), plain_text("the user's late copy"));
        assert!(rig.writes().is_empty(), "nothing put back over it");
        assert!(
            wait(|| rig.shared.entries().len() == 2),
            "the watcher records it"
        );
        assert_eq!(
            texts(&rig.shared.entries())[0],
            ("the user's late copy".into(), None)
        );
    }

    #[test]
    fn a_likely_password_copied_by_the_app_is_written_again_concealed_and_never_kept() {
        let rig = Rig::new("menu-secret", ON);
        rig.user_copy("the user's copy");
        rig.offer(in_messages(), Some(plain_text(TOKEN)));
        rig.end_and_settle();
        assert_eq!(rig.writes(), [written(TOKEN, true)]);
        assert_eq!(rig.pasteboard.current(), PasteboardRead::Concealed);
        assert_eq!(rig.shared.entries().len(), 1);
        assert_eq!(rig.notice_kinds(), [COPIED_NOTICE, PASSWORD_NOTICE]);
    }

    #[test]
    fn where_the_selection_is_follows_the_focus_and_the_switches() {
        let fields = SelectSwitches {
            fields_everywhere: true,
            ..ON
        };
        let no_read_only = SelectSwitches {
            read_only: false,
            ..ON
        };
        use CopyFocus::{EmptyField, Field, Other, Window};
        let none = CopyFocus::None;
        // (focus, switches, app = Everywhere, copied)
        let cases = [
            (EmptyField, ON, false, true),
            (Other, ON, false, true),
            (none, ON, false, true),
            (Field, ON, false, false),
            (Field, fields, false, true),
            (Field, ON, true, true),
            (Window, ON, false, false),
            (Window, fields, false, true),
            (EmptyField, no_read_only, false, false),
            (Other, no_read_only, false, false),
            (none, no_read_only, false, false),
            (Other, no_read_only, true, true),
        ];
        for (index, (focus, switches, everywhere, copied)) in cases.into_iter().enumerate() {
            let rig = Rig::new(&format!("menu-place-{index}"), switches);
            if everywhere {
                rig.shared
                    .set_select_rules([(AppId::parse(CHAT), SelectAppRule::Everywhere)].into());
            }
            rig.offer(offer(focus), Some(plain_text("chat words")));
            rig.end_and_settle();
            let name = format!("{focus:?} {switches:?} everywhere {everywhere}");
            assert_eq!(rig.source.fake.presses(), usize::from(copied), "{name}");
            assert_eq!(rig.shared.entries().len(), usize::from(copied), "{name}");
            if copied {
                assert_eq!(rig.pasteboard.current(), plain_text("chat words"), "{name}");
            }
        }
    }

    fn files() -> PasteboardRead {
        crate::test_support::content(PasteboardContent::Files(vec!["/etc/hosts".into()]))
    }

    impl Rig {
        /// Ends `end` and waits until it was dealt with.
        fn end_with(&self, end: SelectionEnd) {
            let handled = self.handled();
            assert!(self.source.fake.end(end), "watching");
            assert!(wait(|| self.handled() > handled), "dealt with");
        }

        /// Holds the time at the press of the app's offered Copy, which copies nothing by
        /// itself: ends a gesture and waits for the press. The time of the press.
        fn end_and_press(&self) -> Instant {
            let at = Instant::now();
            self.shared.hold_time(Some(at));
            let presses = self.source.fake.presses();
            assert!(self.end(), "watching");
            assert!(wait(|| self.source.fake.presses() > presses), "pressed");
            at
        }

        /// Moves the held time to the end of the wait for the copy of the press made `at`,
        /// and waits until the copier went on, the press still awaited.
        fn past_the_wait(&self, at: Instant) {
            let handled = self.handled();
            self.shared.hold_time(Some(at + PRESS_WAIT));
            assert!(wait(|| self.handled() > handled), "went on");
        }
    }

    /// A drag in the chat's messages, pressed at `from` and released at `at`.
    fn drag(from: f64, at: f64, window: toolcrab_platform::PressWindow) -> SelectionEnd {
        SelectionEnd {
            at: Some((at, 300.0)),
            from: Some((from, 300.0)),
            window,
        }
    }

    #[test]
    fn a_copy_just_before_or_after_the_wait_is_judged_alike() {
        let late = |rig: &Rig, at: Instant, waited: bool| {
            if waited {
                rig.past_the_wait(at);
            } else {
                rig.shared
                    .hold_time(Some(at + PRESS_WAIT - Duration::from_millis(1)));
            }
        };
        for waited in [false, true] {
            let rig = Rig::new(&format!("menu-late-kept-{waited}"), ON);
            rig.user_copy("the user's copy");
            rig.offer(in_messages(), None);
            let at = rig.end_and_press();
            late(&rig, at, waited);
            rig.pasteboard.copy(plain_text("chat words"));
            assert!(
                wait(|| rig.shared.entries().len() == 2),
                "waited {waited}: recorded"
            );
            rig.watcher_saw();
            assert_eq!(
                texts(&rig.shared.entries()),
                [
                    ("chat words".into(), Some(Origin::Selection)),
                    ("the user's copy".into(), None),
                ],
                "waited {waited}: once, as a selection"
            );
            assert_eq!(
                rig.notice_kinds(),
                [COPIED_NOTICE, COPIED_NOTICE],
                "waited {waited}"
            );

            let rig = Rig::new(&format!("menu-late-undone-{waited}"), ON);
            rig.user_copy("the user's copy");
            rig.offer(in_messages(), None);
            let at = rig.end_and_press();
            late(&rig, at, waited);
            rig.pasteboard.copy(files());
            assert_eq!(
                rig.put_back_now(),
                Some(PasteboardContent::Text("the user's copy".into())),
                "waited {waited}: undone"
            );
            rig.watcher_saw();
            assert_eq!(rig.shared.entries().len(), 1, "waited {waited}");
            assert_eq!(rig.notice_kinds(), [COPIED_NOTICE], "waited {waited}");
        }
    }

    #[test]
    fn a_copy_is_judged_only_inside_the_awaited_time() {
        let rig = Rig::new("menu-pending-inside", ON);
        rig.user_copy("the user's copy");
        rig.offer(in_messages(), None);
        let at = rig.end_and_press();
        rig.past_the_wait(at);
        rig.shared
            .hold_time(Some(at + PRESS_PENDING - Duration::from_millis(1)));
        rig.pasteboard.copy(files());
        assert_eq!(
            rig.put_back_now(),
            Some(PasteboardContent::Text("the user's copy".into())),
            "just inside: undone"
        );
        rig.watcher_saw();
        assert_eq!(rig.shared.entries().len(), 1);

        let rig = Rig::new("menu-pending-outside", ON);
        rig.user_copy("the user's copy");
        rig.offer(in_messages(), None);
        let at = rig.end_and_press();
        rig.past_the_wait(at);
        rig.shared.hold_time(Some(at + PRESS_PENDING));
        assert!(
            wait(|| lock(&rig.shared.own_write).press_until.is_none()),
            "no longer awaited"
        );
        rig.pasteboard.copy(files());
        assert!(
            wait(|| rig.shared.entries().len() == 2),
            "just outside: the watcher records it"
        );
        assert_eq!(rig.pasteboard.current(), files(), "never undone");
        assert_eq!(rig.shared.entries()[0].origin, None, "as the user's");
        assert!(rig.pasteboard.snapshot_writes().is_empty());
    }

    #[test]
    fn a_users_copy_while_a_press_is_awaited_is_never_undone_when_it_can_be_told() {
        type Sign = fn(&Rig);
        let cases: [(&str, Sign); 3] = [
            ("the copy key held", |rig| {
                rig.source.fake.hold_copy_key(true)
            }),
            ("another app in front", |rig| {
                rig.source.fake.bring_to_front(Some(Pid(7)));
            }),
            ("a click first (the Edit menu)", |rig| {
                assert!(rig.source.fake.click());
            }),
        ];
        for (index, (name, sign)) in cases.into_iter().enumerate() {
            let rig = Rig::new(&format!("menu-user-told-{index}"), ON);
            rig.user_copy("the user's copy");
            rig.source.fake.bring_to_front(Some(Pid(42)));
            rig.offer(in_messages(), None);
            let at = rig.end_and_press();
            rig.past_the_wait(at);
            sign(&rig);
            rig.pasteboard.copy(files());
            assert!(
                wait(|| rig.shared.entries().len() == 2),
                "{name}: the watcher records it"
            );
            rig.watcher_saw();
            assert_eq!(rig.pasteboard.current(), files(), "{name}: never undone");
            assert_eq!(rig.shared.entries()[0].origin, None, "{name}");
            assert!(rig.pasteboard.snapshot_writes().is_empty(), "{name}");
        }
        // Nothing tells it apart: taken for the pressed Copy's, as files undone.
        let rig = Rig::new("menu-user-untold", ON);
        rig.user_copy("the user's copy");
        rig.source.fake.bring_to_front(Some(Pid(42)));
        rig.offer(in_messages(), None);
        let at = rig.end_and_press();
        rig.past_the_wait(at);
        rig.pasteboard.copy(files());
        assert_eq!(
            rig.put_back_now(),
            Some(PasteboardContent::Text("the user's copy".into()))
        );
    }

    #[test]
    fn toolcrabs_own_write_while_a_press_is_awaited_is_left_to_the_watcher() {
        let rig = Rig::new("menu-own-while-awaited", ON);
        rig.user_copy("the user's copy");
        rig.offer(in_messages(), None);
        let at = rig.end_and_press();
        rig.past_the_wait(at);
        let (shared, board) = (rig.shared.clone(), rig.pasteboard.clone());
        let written = Arc::new(AtomicBool::new(false));
        let done = written.clone();
        std::thread::spawn(move || {
            shared
                .own_write(
                    &board,
                    || {
                        board.copy_text("an entry chosen in the history");
                        Ok(())
                    },
                    || Ok(()),
                )
                .unwrap();
            done.store(true, Ordering::SeqCst);
        });
        assert!(
            wait(|| written.load(Ordering::SeqCst)),
            "the lock is free while the press is awaited"
        );
        assert!(wait(|| rig.shared.entries().len() == 2), "recorded as own");
        rig.watcher_saw();
        assert_eq!(
            rig.pasteboard.current(),
            plain_text("an entry chosen in the history")
        );
        assert!(rig.pasteboard.snapshot_writes().is_empty(), "never undone");
        assert_eq!(
            rig.notice_kinds(),
            [COPIED_NOTICE],
            "no notice for its own write"
        );
    }

    #[test]
    fn an_undo_puts_back_every_type_exactly() {
        let rig = Rig::new("menu-exact", ON);
        let raw = PasteboardSnapshot {
            items: vec![
                vec![
                    ("public.utf8-plain-text".into(), b"3\t4".to_vec()),
                    ("com.microsoft.excel.xls".into(), vec![0, 1, 2, 255]),
                ],
                vec![("com.adobe.pdf".into(), b"%PDF-1.4".to_vec())],
            ],
        };
        rig.pasteboard.copy_raw(plain_text("3\t4"), raw.clone());
        assert!(wait(|| rig.shared.entries().len() == 1));
        rig.offer(in_messages(), Some(files()));
        rig.end_and_settle();
        assert_eq!(
            rig.put_back_now(),
            Some(PasteboardContent::Text("3\t4".into()))
        );
        assert_eq!(rig.pasteboard.snapshot_writes(), [(raw, true)]);
        rig.watcher_saw();
        assert_eq!(rig.shared.entries().len(), 1, "nothing recorded");
        assert_eq!(rig.notice_kinds(), [COPIED_NOTICE]);
    }

    #[test]
    fn a_clipboard_past_the_cap_is_never_pressed_over() {
        for (bytes, pressed) in [(SNAPSHOT_CAP, 1), (SNAPSHOT_CAP + 1, 0)] {
            let rig = Rig::new(&format!("menu-cap-{pressed}"), ON);
            let raw = PasteboardSnapshot {
                items: vec![vec![("public.tiff".into(), vec![0; bytes])]],
            };
            rig.pasteboard.copy_raw(plain_text("a big copy"), raw);
            assert!(wait(|| rig.shared.entries().len() == 1));
            rig.offer(in_messages(), Some(plain_text("chat words")));
            rig.end_and_settle();
            assert_eq!(rig.source.fake.presses(), pressed, "{bytes} bytes");
        }
    }

    #[test]
    fn a_window_drag_a_title_bar_or_the_same_gesture_again_never_presses() {
        use toolcrab_platform::PressWindow::{Content, Moved, TitleBar, Unknown};
        let rig = Rig::new("menu-gestures", ON);
        rig.offer(in_messages(), Some(plain_text("chat words")));
        rig.end_with(drag(100.0, 300.0, Moved));
        rig.end_with(drag(100.0, 300.0, TitleBar));
        assert_eq!(rig.source.fake.presses(), 0, "a window drag, a title bar");
        rig.end_with(drag(100.0, 300.0, Content));
        assert!(wait(|| rig.source.fake.presses() == 1), "a selection");
        rig.end_with(drag(100.0 + DRAG_MIN - 0.1, 300.0, Unknown));
        assert_eq!(rig.source.fake.presses(), 1, "the same gesture again");
        rig.end_with(drag(100.0 + DRAG_MIN, 300.0, Content));
        assert!(
            wait(|| rig.source.fake.presses() == 2),
            "pressed elsewhere: another selection"
        );
        assert!(rig.source.fake.click());
        rig.end_with(drag(100.0 + DRAG_MIN, 300.0, Content));
        assert!(
            wait(|| rig.source.fake.presses() == 3),
            "after a click the same gesture selects anew"
        );
    }
}
