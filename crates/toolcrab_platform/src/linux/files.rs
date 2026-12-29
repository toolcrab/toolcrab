//! Opening and showing files: `xdg-open` opens a file in its default app; the file manager's
//! `org.freedesktop.FileManager1` interface shows files selected, with `xdg-open` on their
//! folders where no file manager serves it; `xdg-open` opens URLs too. The commands are plain
//! Rust, tested on every OS.

use std::error::Error;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

/// `xdg-open target`, without Toolcrab's input and output.
pub fn xdg_open(target: &Path) -> Command {
    let mut command = Command::new("xdg-open");
    command
        .arg(target)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

/// Whether `url` starts with a URI scheme (RFC 3986), so `xdg-open` takes it as a URL, never
/// as an option or a file.
pub fn has_scheme(url: &str) -> bool {
    let Some((scheme, _)) = url.split_once(':') else {
        return false;
    };
    let mut chars = scheme.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic())
        && chars.all(|next| next.is_ascii_alphanumeric() || "+-.".contains(next))
}

/// The folders of `paths`, each once, in order; a path without a folder adds none.
pub fn folders(paths: &[PathBuf]) -> Vec<&Path> {
    crate::files_by_folder(paths)
        .into_iter()
        .map(|(folder, _)| folder)
        .collect()
}

/// Ends a reveal after the file manager's `answer` to `ShowItems`; whether the files are known to
/// be shown. A refusal and a question never asked run `fall_back` (open the folders), whose error
/// is the reveal's; nobody knows yet whether the folders came up. [`Answer::Pending`] runs nothing:
/// a file manager that starts slowly opens the window when it gets the call, and a later refusal
/// opens the folders then ([`late_reveal`]).
pub fn end_reveal<E>(
    answer: &Answer<Result<(), E>>,
    fall_back: impl FnOnce() -> anyhow::Result<()>,
) -> anyhow::Result<bool> {
    match answer {
        Answer::InTime(Ok(())) => Ok(true),
        Answer::Pending => Ok(false),
        Answer::InTime(Err(_)) | Answer::NotAsked(_) => fall_back().map(|()| false),
    }
}

/// Says that the files of a reveal are shown; only the first call counts.
pub type Shown = Arc<dyn Fn() + Send + Sync>;

/// `say` as a [`Shown`].
pub fn shown_once(say: impl FnOnce() + Send + 'static) -> Shown {
    let say = Mutex::new(Some(say));
    Arc::new(move || {
        let say = lock(&say).take();
        if let Some(say) = say {
            say();
        }
    })
}

/// Opens each of the [`folders`] of `paths` with `open`, also after one failed. The first error is
/// returned and the kind of each later one logged. `open` gets what to run once its folder is
/// known to be open; `shown` runs when that happened for every folder.
pub fn open_folders(
    paths: &[PathBuf],
    mut open: impl FnMut(&Path, Box<dyn FnOnce() + Send>) -> anyhow::Result<()>,
    shown: &Shown,
) -> anyhow::Result<()> {
    let folders = folders(paths);
    let missing = Arc::new(AtomicUsize::new(folders.len()));
    let mut first = Ok(());
    for folder in folders {
        let (missing, shown) = (missing.clone(), shown.clone());
        let opened = Box::new(move || {
            if missing.fetch_sub(1, Ordering::SeqCst) == 1 {
                shown();
            }
        });
        match open(folder, opened) {
            Err(error) if first.is_ok() => first = Err(error),
            Err(error) => log::error!(
                "cannot open one more folder of the files to show: {}",
                loggable_kind(error.as_ref())
            ),
            Ok(()) => {}
        }
    }
    first
}

/// The kind of `error` for a log line, never its text, which may quote a path or a URI: the name
/// of a D-Bus error, else the `io::ErrorKind` at its root, else a fixed text.
pub fn loggable_kind(error: &(dyn Error + 'static)) -> String {
    #[cfg(target_os = "linux")]
    if let Some(kind) = error.downcast_ref().and_then(os::bus_error_kind) {
        return kind;
    }
    anyhow::Chain::new(error)
        .find_map(|error| {
            error
                .downcast_ref::<io::Error>()
                // How `zbus::Error` holds its I/O errors.
                .or_else(|| error.downcast_ref::<Arc<io::Error>>().map(Arc::as_ref))
        })
        .map_or_else(
            || "other error".to_string(),
            |error| format!("{:?}", error.kind()),
        )
}

/// Logs the kind of a refusal in `answer`, that no answer came within `timeout`, or why the file
/// manager was not asked.
pub fn log_answer<E: Error + 'static>(answer: &Answer<Result<(), E>>, timeout: Duration) {
    match answer {
        Answer::InTime(Ok(())) => {}
        Answer::InTime(Err(error)) => log::warn!(
            "the file manager cannot show the files: {}",
            loggable_kind(error)
        ),
        Answer::Pending => {
            log::info!("the file manager did not answer within {timeout:?}; still waiting");
        }
        Answer::NotAsked(error) => log::warn!(
            "cannot start a thread to ask the file manager: {}",
            loggable_kind(error)
        ),
    }
}

/// What [`answer_within`] got.
#[derive(Debug)]
pub enum Answer<T> {
    InTime(T),
    /// None yet; it goes to `late` when it comes.
    Pending,
    /// The thread could not start: nothing was asked, and `late` never runs.
    NotAsked(io::Error),
}

/// Runs `ask` on its own thread and gives its answer when it comes within `timeout`; an answer
/// that comes later goes to `late` on that thread instead, so it is never lost.
pub fn answer_within<T: Send + 'static>(
    timeout: Duration,
    ask: impl FnOnce() -> T + Send + 'static,
    late: impl FnOnce(T) + Send + 'static,
) -> Answer<T> {
    answer_on(
        |work| {
            std::thread::Builder::new()
                .name("file manager".into())
                .spawn(work)
                .map(drop)
        },
        timeout,
        ask,
        late,
    )
}

/// [`answer_within`] on the thread that `start` gives the work to.
fn answer_on<T: Send + 'static>(
    start: impl FnOnce(Box<dyn FnOnce() + Send>) -> io::Result<()>,
    timeout: Duration,
    ask: impl FnOnce() -> T + Send + 'static,
    late: impl FnOnce(T) + Send + 'static,
) -> Answer<T> {
    let slot = Arc::new(Mutex::new(Slot::Waiting));
    let (sender, answered) = mpsc::sync_channel(1);
    let shared = slot.clone();
    let started = start(Box::new(move || {
        let answer = ask();
        let mut slot = lock(&shared);
        if matches!(*slot, Slot::GaveUp) {
            drop(slot);
            late(answer);
        } else {
            *slot = Slot::Answered(answer);
            drop(slot);
            let _ = sender.send(());
        }
    }));
    if let Err(error) = started {
        return Answer::NotAsked(error);
    }
    let _ = answered.recv_timeout(timeout);
    let mut slot = lock(&slot);
    match std::mem::replace(&mut *slot, Slot::GaveUp) {
        Slot::Answered(answer) => Answer::InTime(answer),
        Slot::Waiting | Slot::GaveUp => Answer::Pending,
    }
}

/// Where the answer of [`answer_on`] stands.
enum Slot<T> {
    Waiting,
    Answered(T),
    GaveUp,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// What a reveal does with the file manager's answer that came after the reveal returned: a success runs `shown`; a refusal runs `fall_back` (open the folders). The kind of a
/// refusal and of a failed `fall_back` is logged.
pub fn late_reveal<E: Error + 'static>(
    answer: Result<(), E>,
    shown: impl FnOnce(),
    fall_back: impl FnOnce() -> anyhow::Result<()>,
) {
    let Err(error) = answer else {
        shown();
        return;
    };
    log::warn!(
        "the file manager failed to show the files late: {}; opening the folders",
        loggable_kind(&error)
    );
    if let Err(error) = fall_back() {
        log::error!(
            "cannot open the folders of the files to show: {}",
            loggable_kind(error.as_ref())
        );
    }
}

#[cfg(target_os = "linux")]
mod os {
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use anyhow::{Context, Result, ensure};

    use crate::RevealTarget;

    const FILE_MANAGER: &str = "org.freedesktop.FileManager1";
    const FILE_MANAGER_PATH: &str = "/org/freedesktop/FileManager1";
    /// The longest a reveal waits for the file manager's answer.
    const SHOW_TIMEOUT: Duration = Duration::from_secs(2);

    /// Opens `path` in its default app; an error when `xdg-open` fails within
    /// [`crate::launch::OPEN_WAIT`].
    pub(crate) fn open_file(path: &Path) -> Result<()> {
        let command = super::super::in_session(super::xdg_open(path));
        crate::spawn_detached_and_check(command, crate::launch::OPEN_WAIT)
    }

    /// Opens a folder. Returns once `xdg-open` started; its failure is only logged.
    pub(crate) fn start_open(folder: &Path) -> Result<()> {
        super::super::launch(super::xdg_open(folder)).context("cannot run `xdg-open`")
    }

    /// [`start_open`]; `opened` runs on another thread once `xdg-open` succeeded or still runs
    /// after [`crate::launch::OPEN_WAIT`], and never when it fails.
    fn start_open_and_tell(folder: &Path, opened: impl FnOnce() + Send + 'static) -> Result<()> {
        let command = super::super::in_session(super::xdg_open(folder));
        crate::launch::spawn_and_tell(command, crate::launch::OPEN_WAIT, opened)
            .context("cannot run `xdg-open`")
    }

    pub(crate) fn open_url(url: &str) -> Result<()> {
        ensure!(super::has_scheme(url), "not a URL: {url}");
        super::super::launch(super::xdg_open(Path::new(url))).context("cannot run `xdg-open`")
    }

    pub(crate) fn reveal_files(paths: &[PathBuf]) -> Result<()> {
        reveal_files_answered(paths, || {}).map(drop)
    }

    /// [`reveal_files`], and whether the file manager said it shows them. After `false`,
    /// `shown_late` runs once it says so, or once all their folders opened instead.
    fn reveal_files_answered(
        paths: &[PathBuf],
        shown_late: impl FnOnce() + Send + 'static,
    ) -> Result<bool> {
        ensure!(!paths.is_empty(), "no files to show");
        let uris: Vec<String> = paths
            .iter()
            .map(|path| super::super::selection::file_uri(path))
            .collect();
        let owned = paths.to_vec();
        let shown = super::shown_once(shown_late);
        let late = shown.clone();
        let answer = super::answer_within(
            SHOW_TIMEOUT,
            move || show_items(&uris),
            move |answer| {
                super::late_reveal(
                    answer,
                    || late(),
                    || super::open_folders(&owned, start_open_and_tell, &late),
                );
            },
        );
        super::log_answer(&answer, SHOW_TIMEOUT);
        super::end_reveal(&answer, || {
            super::open_folders(paths, start_open_and_tell, &shown)
        })
    }

    pub(crate) fn reveal_in_file_manager(path: &Path) -> Result<()> {
        reveal_in_file_manager_answered(path, || {}).map(drop)
    }

    pub(crate) fn reveal_in_file_manager_answered(
        path: &Path,
        shown_late: impl FnOnce() + Send + 'static,
    ) -> Result<bool> {
        match crate::reveal_target(path, Path::exists)? {
            RevealTarget::Select(path) => reveal_files_answered(&[path.to_path_buf()], shown_late),
            RevealTarget::OpenFolder(folder) => {
                start_open_and_tell(folder, shown_late).map(|()| false)
            }
        }
    }

    /// The name of the D-Bus error in `error`, or a fixed text for a failure to reach the bus;
    /// `None` for the rest.
    pub(super) fn bus_error_kind(error: &zbus::Error) -> Option<String> {
        use zbus::DBusError;

        match error {
            zbus::Error::MethodError(name, ..) => Some(name.to_string()),
            zbus::Error::FDO(error) => Some(error.name().to_string()),
            zbus::Error::Address(_) => Some("bad bus address".into()),
            zbus::Error::Handshake(_) => Some("bus handshake failed".into()),
            _ => None,
        }
    }

    fn show_items(uris: &[String]) -> zbus::Result<()> {
        let connection = zbus::blocking::Connection::session()?;
        connection.call_method(
            Some(FILE_MANAGER),
            FILE_MANAGER_PATH,
            Some(FILE_MANAGER),
            "ShowItems",
            &(uris, ""),
        )?;
        Ok(())
    }
}

#[cfg(target_os = "linux")]
pub(crate) use os::{
    open_file, open_url, reveal_files, reveal_in_file_manager, reveal_in_file_manager_answered,
    start_open,
};

#[cfg(test)]
mod tests {
    use super::*;

    fn args(command: &Command) -> Vec<&std::ffi::OsStr> {
        command.get_args().collect()
    }

    #[test]
    fn only_a_refusal_and_a_question_never_asked_open_the_folders_and_neither_counts_as_shown() {
        let end = |answer: Answer<Result<(), &str>>, opens: anyhow::Result<()>| {
            let mut opened = false;
            let shown = end_reveal(&answer, || {
                opened = true;
                opens
            });
            (shown.map_err(|error| error.to_string()), opened)
        };
        let not_asked = || Answer::NotAsked(io::ErrorKind::WouldBlock.into());
        assert_eq!(end(Answer::InTime(Ok(())), Ok(())), (Ok(true), false));
        assert_eq!(
            end(Answer::Pending, Ok(())),
            (Ok(false), false),
            "still on its way, so no second window and no error"
        );
        for refused in [Answer::InTime(Err("no such interface")), not_asked()] {
            assert_eq!(
                end(refused, Ok(())),
                (Ok(false), true),
                "the folders were only started"
            );
        }
        for refused in [Answer::InTime(Err("no such interface")), not_asked()] {
            assert_eq!(
                end(refused, Err(anyhow::anyhow!("no xdg-open"))),
                (Err("no xdg-open".into()), true)
            );
        }
    }

    /// Opens the folders of `/a/1`, `/b/2`, `/a/3` and `/c/4`, failing for those in `fail`: the
    /// folders tried, the result, what to run once each opened, and how often all were shown.
    #[expect(
        clippy::type_complexity,
        reason = "one test helper takes it apart at once"
    )]
    fn open_three(
        fail: &[&str],
    ) -> (
        Vec<PathBuf>,
        Result<(), String>,
        Vec<Box<dyn FnOnce() + Send>>,
        Arc<AtomicUsize>,
    ) {
        let paths = ["/a/1", "/b/2", "/a/3", "/c/4"].map(PathBuf::from);
        let count = Arc::new(AtomicUsize::new(0));
        let counted = count.clone();
        let shown: Shown = Arc::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
        });
        let (mut tried, mut opened) = (Vec::new(), Vec::new());
        let result = open_folders(
            &paths,
            |folder, done| {
                tried.push(folder.to_path_buf());
                if fail.iter().any(|fails| Path::new(fails) == folder) {
                    anyhow::bail!("cannot open {}", folder.display());
                }
                opened.push(done);
                Ok(())
            },
            &shown,
        );
        (
            tried,
            result.map_err(|error| error.to_string()),
            opened,
            count,
        )
    }

    #[test]
    fn every_folder_is_tried_and_the_first_error_is_given_back() {
        for (fail, first) in [
            (&[][..], None),
            (&["/a"], Some("cannot open /a")),
            (&["/b"], Some("cannot open /b")),
            (&["/c"], Some("cannot open /c")),
            (&["/b", "/c"], Some("cannot open /b")),
            (&["/a", "/b", "/c"], Some("cannot open /a")),
        ] {
            let (tried, result, ..) = open_three(fail);
            assert_eq!(
                tried,
                ["/a", "/b", "/c"].map(PathBuf::from),
                "failing: {fail:?}"
            );
            assert_eq!(result.err().as_deref(), first, "failing: {fail:?}");
        }
    }

    #[test]
    fn the_files_count_as_shown_once_every_folder_opened() {
        let (_, _, opened, shown) = open_three(&[]);
        let mut counts = Vec::new();
        for done in opened {
            counts.push(shown.load(Ordering::SeqCst));
            done();
        }
        counts.push(shown.load(Ordering::SeqCst));
        assert_eq!(counts, [0, 0, 0, 1]);

        let (_, _, opened, shown) = open_three(&["/b"]);
        for done in opened {
            done();
        }
        assert_eq!(shown.load(Ordering::SeqCst), 0, "one folder failed");
    }

    #[test]
    fn files_without_a_folder_open_nothing_and_never_count_as_shown() {
        let shown: Shown = Arc::new(|| panic!("nothing was shown"));
        let open = |_: &Path, _: Box<dyn FnOnce() + Send>| panic!("nothing to open");
        assert!(open_folders(&[PathBuf::from("/")], open, &shown).is_ok());
        assert!(open_folders(&[], open, &shown).is_ok());
    }

    #[test]
    fn shown_is_said_once_and_dropped_unsaid_with_its_last_holder() {
        let (say, said) = mpsc::channel();
        let shown = shown_once(move || say.send(()).unwrap());
        shown();
        shown.clone()();
        assert_eq!(said.try_iter().count(), 1);

        let (say, said) = mpsc::channel::<()>();
        let shown = shown_once(move || say.send(()).unwrap());
        drop(shown.clone());
        assert_eq!(said.try_recv(), Err(mpsc::TryRecvError::Empty));
        drop(shown);
        assert_eq!(said.try_recv(), Err(mpsc::TryRecvError::Disconnected));
    }

    #[test]
    fn a_thread_that_cannot_start_asks_nothing_and_is_told_apart_from_a_slow_answer() {
        let (ran, runs) = mpsc::channel();
        let late = ran.clone();
        let answer = answer_on(
            |_| Err(io::ErrorKind::WouldBlock.into()),
            Duration::from_secs(30),
            move || ran.send("ask").unwrap(),
            move |()| late.send("late").unwrap(),
        );
        assert!(
            matches!(&answer, Answer::NotAsked(error) if error.kind() == io::ErrorKind::WouldBlock),
            "{answer:?}"
        );
        assert_eq!(
            runs.recv(),
            Err(mpsc::RecvError),
            "neither ran, and neither is kept for later"
        );
    }

    #[test]
    fn an_answer_in_time_is_given_back_and_a_late_one_goes_to_late() {
        let (late, got) = mpsc::channel();
        let answer = answer_within(
            Duration::from_secs(30),
            || 7,
            move |n| late.send(n).unwrap(),
        );
        assert!(matches!(answer, Answer::InTime(7)), "{answer:?}");
        assert!(got.try_recv().is_err(), "not late");

        let (release, held) = mpsc::channel::<()>();
        let (late, got) = mpsc::channel();
        let answer = answer_within(
            Duration::ZERO,
            move || {
                held.recv().unwrap();
                8
            },
            move |n| late.send(n).unwrap(),
        );
        assert!(matches!(answer, Answer::Pending), "{answer:?}");
        release.send(()).unwrap();
        assert_eq!(got.recv_timeout(Duration::from_secs(30)), Ok(8));
    }

    #[test]
    fn an_answer_racing_the_timeout_goes_to_exactly_one_side() {
        for _ in 0..200 {
            let (late, got) = mpsc::channel();
            let answer = answer_within(
                Duration::from_micros(50),
                || 1,
                move |n| {
                    late.send(n).unwrap();
                },
            );
            let late = got.recv_timeout(Duration::from_secs(30)).ok();
            assert!(
                matches!(
                    (&answer, late),
                    (Answer::InTime(1), None) | (Answer::Pending, Some(1))
                ),
                "{answer:?} {late:?}"
            );
        }
    }

    #[test]
    fn only_a_late_refusal_opens_the_folders_and_only_a_late_success_says_shown() {
        let opened = std::cell::Cell::new(0);
        let shown = std::cell::Cell::new(0);
        let open = |result: anyhow::Result<()>| {
            opened.set(opened.get() + 1);
            result
        };
        let say_shown = || shown.set(shown.get() + 1);
        late_reveal::<io::Error>(Ok(()), say_shown, || open(Ok(())));
        assert_eq!(
            (opened.get(), shown.get()),
            (0, 1),
            "shown late: said, nothing opens"
        );
        late_reveal(
            Err(io::Error::other("the file manager crashed")),
            say_shown,
            || open(Ok(())),
        );
        assert_eq!(
            (opened.get(), shown.get()),
            (1, 1),
            "refused late: the folders open, not shown"
        );
        late_reveal(Err(io::Error::other("no file manager")), say_shown, || {
            open(Err(anyhow::anyhow!("no xdg-open")))
        });
        assert_eq!(
            (opened.get(), shown.get()),
            (2, 1),
            "tried once, and its failure only logged"
        );
    }

    #[test]
    fn an_io_error_is_found_below_the_errors_that_wrap_it() {
        let shared = Arc::new(io::Error::new(io::ErrorKind::ConnectionRefused, "/Hush"));
        assert_eq!(loggable_kind(&shared), "ConnectionRefused");
        let wrapped = anyhow::Error::new(shared).context("/Hush").context("/Hush");
        assert_eq!(loggable_kind(wrapped.as_ref()), "ConnectionRefused");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_bus_error_is_logged_by_its_name_without_its_message() {
        let name = "org.freedesktop.DBus.Error.ServiceUnknown";
        let call = zbus::Message::method_call("/", "ShowItems")
            .unwrap()
            .build(&())
            .unwrap();
        let reply = zbus::Message::error(&call.header(), name)
            .unwrap()
            .build(&"no file:///Hushfolder/Hushname.pdf")
            .unwrap();
        let refused = zbus::Error::from(reply);
        assert!(refused.to_string().contains("Hush"));
        assert_eq!(loggable_kind(&refused), name);

        let text = || "/Hushfolder".to_string();
        let denied = zbus::fdo::Error::AccessDenied(text());
        for (error, kind) in [
            (
                zbus::Error::FDO(Box::new(denied)),
                "org.freedesktop.DBus.Error.AccessDenied",
            ),
            (zbus::Error::Address(text()), "bad bus address"),
            (zbus::Error::Handshake(text()), "bus handshake failed"),
            (
                zbus::Error::from(io::Error::new(io::ErrorKind::NotFound, text())),
                "NotFound",
            ),
            (zbus::Error::Failure(text()), "other error"),
        ] {
            assert_eq!(loggable_kind(&error), kind);
        }
    }

    /// The log lines of the calling thread since its first call.
    fn logged_here() -> Vec<String> {
        use std::cell::RefCell;

        thread_local!(static LINES: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) });
        struct Capture;
        impl log::Log for Capture {
            fn enabled(&self, _: &log::Metadata) -> bool {
                true
            }
            fn log(&self, record: &log::Record) {
                LINES.with_borrow_mut(|lines| lines.push(record.args().to_string()));
            }
            fn flush(&self) {}
        }
        if log::set_logger(&Capture).is_ok() {
            log::set_max_level(log::LevelFilter::Trace);
        }
        LINES.with_borrow(Vec::clone)
    }

    #[test]
    fn a_failed_reveal_logs_the_kind_of_its_errors_and_no_path_or_uri() {
        use std::io::{Error, ErrorKind};

        assert_eq!(logged_here(), Vec::<String>::new());
        let uri = "no such file: file:///Hushfolder/Hushname.pdf";
        let path = "cannot open /Hushfolder/Hushname.pdf";
        log_answer(
            &Answer::InTime(Err(Error::new(ErrorKind::NotFound, uri))),
            Duration::from_secs(2),
        );
        log_answer::<Error>(&Answer::Pending, Duration::from_secs(2));
        log_answer::<Error>(&Answer::InTime(Ok(())), Duration::from_secs(2));
        log_answer::<Error>(
            &Answer::NotAsked(Error::new(ErrorKind::WouldBlock, path)),
            Duration::from_secs(2),
        );
        late_reveal(
            Err(Error::new(ErrorKind::TimedOut, uri)),
            || {},
            || Err(anyhow::Error::new(Error::new(ErrorKind::PermissionDenied, path)).context(path)),
        );
        late_reveal(
            Err(Error::other(uri)),
            || {},
            || Err(anyhow::anyhow!("{path}")),
        );
        let folders = ["/Hush1/a", "/Hush2/b"].map(PathBuf::from);
        let denied = |_: &Path, _: Box<dyn FnOnce() + Send>| {
            Err(anyhow::Error::new(Error::new(ErrorKind::PermissionDenied, path)).context(path))
        };
        assert!(open_folders(&folders, denied, &shown_once(|| {})).is_err());
        let lines = logged_here();
        assert!(
            !lines.iter().any(|line| line.contains("Hush")),
            "{lines:#?}"
        );
        assert_eq!(
            lines,
            [
                "the file manager cannot show the files: NotFound",
                "the file manager did not answer within 2s; still waiting",
                "cannot start a thread to ask the file manager: WouldBlock",
                "the file manager failed to show the files late: TimedOut; opening the folders",
                "cannot open the folders of the files to show: PermissionDenied",
                "the file manager failed to show the files late: Other; opening the folders",
                "cannot open the folders of the files to show: other error",
                "cannot open one more folder of the files to show: PermissionDenied",
            ]
        );
    }

    #[test]
    fn xdg_open_gets_the_path_as_one_argument_whatever_it_holds() {
        for path in [
            "/a",
            "/home/u/a b; rm -rf ~.png",
            "/-flag",
            "/$(x)/`y`/'q\"",
        ] {
            let command = xdg_open(Path::new(path));
            assert_eq!(command.get_program(), "xdg-open");
            assert_eq!(args(&command), [std::ffi::OsStr::new(path)], "{path}");
        }
    }

    #[test]
    fn the_opener_gets_the_hidden_wayland_display_back_and_keeps_the_rest() {
        use std::ffi::OsStr;

        let url = "https://brew.sh";
        let restored = super::super::with_session_display(
            xdg_open(Path::new(url)),
            Some(OsStr::new("wayland-0")),
        );
        assert_eq!(restored.get_program(), "xdg-open");
        assert_eq!(args(&restored), [OsStr::new(url)]);
        let envs: Vec<_> = restored.get_envs().collect();
        assert_eq!(
            envs,
            [(OsStr::new("WAYLAND_DISPLAY"), Some(OsStr::new("wayland-0")))],
            "only the display is set; nothing is cleared or removed"
        );

        let untouched = super::super::with_session_display(xdg_open(Path::new(url)), None);
        assert_eq!(
            untouched.get_envs().count(),
            0,
            "nothing hidden: inherited as is"
        );
        assert_eq!(args(&untouched), [OsStr::new(url)]);
    }

    #[test]
    fn only_a_url_with_a_scheme_is_opened() {
        for url in [
            "https://brew.sh",
            "http://x",
            "mailto:someone@example.com",
            "x-scheme+v1.2:rest",
            "A:",
        ] {
            assert!(has_scheme(url), "{url}");
        }
        for not_url in [
            "",
            "brew.sh",
            "-https://x",
            "--help",
            "/path/with:colon",
            "1http://x",
            ":nothing",
            "ht tp://x",
            "ht_tp://x",
            "./a:b",
        ] {
            assert!(!has_scheme(not_url), "{not_url}");
        }
    }

    #[test]
    fn each_folder_is_opened_once_in_order() {
        let paths = |list: &[&str]| list.iter().map(PathBuf::from).collect::<Vec<_>>();
        assert_eq!(folders(&[]), Vec::<&Path>::new());
        assert_eq!(folders(&paths(&["/a/x"])), [Path::new("/a")]);
        assert_eq!(
            folders(&paths(&["/b/x", "/a/y", "/b/z", "/a/b/c"])),
            [Path::new("/b"), Path::new("/a"), Path::new("/a/b")]
        );
        assert_eq!(folders(&paths(&["/"])), Vec::<&Path>::new(), "no folder");
        assert_eq!(folders(&paths(&["/x"])), [Path::new("/")]);
    }
}
