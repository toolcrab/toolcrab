//! Opening and showing files: `xdg-open` opens a file in its default app; the file manager's
//! `org.freedesktop.FileManager1` interface shows files selected, with `xdg-open` on their
//! folders where no file manager serves it; `xdg-open` opens URLs too. The commands are plain
//! Rust, tested on every OS.

use std::error::Error;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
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

/// Whether a reveal opens the files' folders instead, after the file manager's `answer` to
/// `ShowItems`: only a refusal does. No answer in time (`None`) counts as shown: the call is
/// still on its way and a file manager that starts slowly opens the window when it gets it; a
/// later refusal opens the folders then (`late_reveal`).
pub fn reveal_falls_back<E>(answer: &Option<Result<(), E>>) -> bool {
    matches!(answer, Some(Err(_)))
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

/// Logs the kind of a refusal in `answer`, or that no answer came within `timeout`.
pub fn log_answer<E: Error + 'static>(answer: &Option<Result<(), E>>, timeout: Duration) {
    match answer {
        Some(Ok(())) => {}
        Some(Err(error)) => log::warn!(
            "the file manager cannot show the files: {}",
            loggable_kind(error)
        ),
        None => log::info!("the file manager did not answer within {timeout:?}; still waiting"),
    }
}

/// Runs `ask` on its own thread and gives its answer when it comes within `timeout`; an answer
/// that comes later goes to `late` on that thread instead, so it is never lost.
pub fn answer_within<T: Send + 'static>(
    timeout: Duration,
    ask: impl FnOnce() -> T + Send + 'static,
    late: impl FnOnce(T) + Send + 'static,
) -> Option<T> {
    let slot = Arc::new(Mutex::new(Slot::Waiting));
    let (sender, answered) = mpsc::sync_channel(1);
    let shared = slot.clone();
    let spawned = std::thread::Builder::new()
        .name("file manager".into())
        .spawn(move || {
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
        });
    if spawned.is_err() {
        return None;
    }
    let _ = answered.recv_timeout(timeout);
    // Decided under the lock, so an answer racing the timeout goes to exactly one side.
    let mut slot = lock(&slot);
    match std::mem::replace(&mut *slot, Slot::GaveUp) {
        Slot::Answered(answer) => Some(answer),
        Slot::Waiting | Slot::GaveUp => None,
    }
}

/// Where `answer_within`'s answer stands.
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

/// What a reveal does with the file manager's answer that came after the reveal counted as
/// shown: a success runs `shown`; a refusal runs `fall_back` (open the folders). The kind of a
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

    /// Opens `path` in its default app; an error when `xdg-open` fails within `OPEN_WAIT`.
    pub(crate) fn open_file(path: &Path) -> Result<()> {
        let command = super::super::in_session(super::xdg_open(path));
        crate::spawn_detached_and_check(command, crate::launch::OPEN_WAIT)
    }

    /// Opens a folder. Returns once `xdg-open` started; its failure is only logged.
    pub(crate) fn start_open(folder: &Path) -> Result<()> {
        super::super::launch(super::xdg_open(folder)).context("cannot run `xdg-open`")
    }

    pub(crate) fn open_url(url: &str) -> Result<()> {
        ensure!(super::has_scheme(url), "not a URL: {url}");
        super::super::launch(super::xdg_open(Path::new(url))).context("cannot run `xdg-open`")
    }

    pub(crate) fn reveal_files(paths: &[PathBuf]) -> Result<()> {
        reveal_files_answered(paths, || {}).map(drop)
    }

    /// `reveal_files`, and whether the file manager answered in time (`false`: still waiting;
    /// `shown_late` runs if it then says it showed them).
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
        let answer = super::answer_within(
            SHOW_TIMEOUT,
            move || show_items(&uris),
            move |shown| {
                super::late_reveal(shown, shown_late, || {
                    super::folders(&owned).into_iter().try_for_each(start_open)
                });
            },
        );
        super::log_answer(&answer, SHOW_TIMEOUT);
        if super::reveal_falls_back(&answer) {
            super::folders(paths).into_iter().try_for_each(start_open)?;
        }
        Ok(answer.is_some())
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
            RevealTarget::OpenFolder(folder) => start_open(folder).map(|()| true),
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
    fn only_a_refusal_from_the_file_manager_opens_the_folders() {
        assert!(!reveal_falls_back::<String>(&Some(Ok(()))), "shown");
        assert!(
            reveal_falls_back(&Some(Err("no such interface"))),
            "refused: the folders open instead"
        );
        assert!(
            !reveal_falls_back::<String>(&None),
            "no answer in time: still on its way, so no second window and no error"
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
        assert_eq!(answer, Some(7));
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
        assert_eq!(answer, None, "no answer in time");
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
            assert_eq!(answer.xor(late), Some(1), "{answer:?} {late:?}");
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
            &Some(Err(Error::new(ErrorKind::NotFound, uri))),
            Duration::from_secs(2),
        );
        log_answer::<Error>(&None, Duration::from_secs(2));
        log_answer::<Error>(&Some(Ok(())), Duration::from_secs(2));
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
                "the file manager failed to show the files late: TimedOut; opening the folders",
                "cannot open the folders of the files to show: PermissionDenied",
                "the file manager failed to show the files late: Other; opening the folders",
                "cannot open the folders of the files to show: other error",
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
