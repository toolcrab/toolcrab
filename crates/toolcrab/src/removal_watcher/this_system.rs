//! The entry point of `toolcrab watch-removal` and the real [`Outside`].

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use log::Level;
use toolcrab_platform::Support;
use toolcrab_platform::removal_watch::reader;
#[cfg(target_os = "macos")]
pub(super) use toolcrab_platform::removal_watch::trigger::Launchd as SystemJob;
#[cfg(target_os = "linux")]
pub(super) use toolcrab_platform::removal_watch::trigger::Systemd as SystemJob;
use toolcrab_platform::removal_watch::trigger::{
    WatcherPlaces, delete_from_inside, remove_from_inside,
};
use toolcrab_platform::removal_watch::{Answer, Facts, Lookup, Permit, Removal, Unanswered};
use toolcrab_update::bundle;

use super::clean_up::Line;
use super::{Outside, window};

/// The one argument with which the system's job starts the kept copy: the `args` of
/// [`toolcrab_platform::removal_watch::trigger::install_or_renew`]. Not in the usage text, because
/// it is not for people.
///
/// Decision record: `docs/adr/0139-removal-watcher-asks-never-acts-alone.md`.
pub const COMMAND: &str = "watch-removal";

/// Whether `args` start the watcher: [`COMMAND`] alone.
pub fn handles(args: &[String]) -> bool {
    matches!(args, [arg] if arg == COMMAND)
}

/// Runs the watcher to its end. Call it on the main thread, which must be the only one. The process
/// must then end at once with the exit code 0, also when the watcher could not run; on macOS it ends
/// inside this call when a question was shown.
///
/// Decision record: `docs/adr/0139-removal-watcher-asks-never-acts-alone.md`.
pub fn watch() {
    log::info!(
        "removal watcher: Toolcrab {} started",
        env!("CARGO_PKG_VERSION")
    );
    window::with_windows(|windows| match places() {
        Ok(places) => super::run(&mut ThisSystem { places, windows }),
        Err(error) => log::error!("removal watcher: cannot run: {error:#}"),
    });
}

/// Where the watcher of this user is. An error in a test build and in a debug build, so neither
/// reaches a real watcher. Reads only the environment.
///
/// Decision record: `docs/adr/0139-removal-watcher-asks-never-acts-alone.md`.
pub(super) fn places() -> Result<WatcherPlaces> {
    this_build_may_reach_the_watcher()?;
    let dirs = toolcrab_platform::app_dirs()?;
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var_os("HOME").context("HOME is not set")?;
        Ok(WatcherPlaces::macos(Path::new(&home), &dirs.data))
    }
    #[cfg(target_os = "linux")]
    {
        let config_home = dirs.config.parent().context("no config folder")?;
        Ok(WatcherPlaces::linux(config_home, &dirs.data))
    }
}

/// The gate of [`places`]: an error in a test build and in a debug build.
pub(super) fn this_build_may_reach_the_watcher() -> Result<()> {
    may_reach_the_watcher(
        toolcrab_platform::login_item::support(),
        cfg!(debug_assertions),
    )
}

/// The gate of [`places`], for the support of the start at login and whether this is a `development`
/// build.
fn may_reach_the_watcher(launch_at_login: Support, development: bool) -> Result<()> {
    ensure!(
        launch_at_login.usable() && !development,
        "this build of Toolcrab has no removal watcher"
    );
    Ok(())
}

pub(super) struct ThisSystem {
    pub(super) places: WatcherPlaces,
    pub(super) windows: window::Windows,
}

/// Runs `clean_up` with its lines shown in the window of `question`, and returns what it gave. The
/// window does not show the end yet.
pub(super) fn clean_up_in_window(
    question: window::OpenQuestion,
    clean_up: impl FnOnce(&mut dyn FnMut(Line)) -> Result<()>,
) -> (window::Progress, Result<()>) {
    let progress = question.start_clean_up();
    let result = clean_up(&mut |line| progress.add(line));
    (progress, result)
}

impl Outside for ThisSystem {
    type OpenQuestion = window::OpenQuestion;
    type Progress = window::Progress;

    fn now(&mut self) -> Instant {
        Instant::now()
    }

    fn wait(&mut self, how_long: Duration) {
        std::thread::sleep(how_long);
    }

    fn read_facts(&mut self) -> Facts {
        reader::read_facts(&self.places.kept_folder, &known_places(), &stranded)
    }

    fn open_question(&mut self, removal: Removal) -> Result<window::OpenQuestion, Unanswered> {
        self.windows.open(removal)
    }

    fn wait_for_answer(
        &mut self,
        question: &mut window::OpenQuestion,
        how_long: Duration,
    ) -> Option<Result<Answer, Unanswered>> {
        question.wait(how_long)
    }

    fn show_nothing_removed(&mut self, question: window::OpenQuestion) {
        question.show_nothing_removed();
    }

    fn clean_up(
        &mut self,
        question: window::OpenQuestion,
        permit: &Permit,
    ) -> (window::Progress, Result<()>) {
        clean_up_in_window(question, |told| super::clean_up::clean_up(permit, told))
    }

    fn show_result(&mut self, progress: window::Progress, failed: bool) {
        progress.finish(failed);
    }

    fn delete_watcher(&mut self) -> Result<()> {
        delete_from_inside(&self.places)
    }

    fn remove_watcher(&mut self) -> Result<()> {
        remove_from_inside(&self.places, &SystemJob::watcher())
    }

    fn log(&mut self, level: Level, line: &str) {
        log::log!(level, "{line}");
    }
}

/// Where Toolcrab is normally installed: the app in both Applications folders on macOS, the
/// package's program on Linux. An AppImage has no usual place.
fn known_places() -> Vec<PathBuf> {
    if cfg!(target_os = "linux") {
        return vec!["/usr/bin/toolcrab".into()];
    }
    crate::move_app::applications_folders()
        .into_iter()
        .map(|folder| folder.join(bundle::APP_NAME))
        .collect()
}

/// The copy of `app` that an update moved aside ([`bundle::stranded_at`]). `Unreadable` when none
/// was found but one of its places could not be looked at.
fn stranded(app: &Path) -> Lookup<PathBuf> {
    if let Some(aside) = bundle::stranded_at(app) {
        return Lookup::Found(aside);
    }
    let places = [
        app.to_path_buf(),
        bundle::hidden(app),
        app.with_file_name(bundle::SHARED_HIDDEN_NAME),
    ];
    let unreadable = places.iter().any(|place| {
        std::fs::symlink_metadata(place).is_err_and(|error| error.kind() != ErrorKind::NotFound)
    });
    if unreadable {
        Lookup::Unreadable
    } else {
        Lookup::Nothing
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_lone_command_starts_the_watcher() {
        let handled = |words: &[&str]| {
            let args: Vec<String> = words.iter().map(|word| word.to_string()).collect();
            handles(&args)
        };
        assert!(handled(&["watch-removal"]));
        for other in [
            &[][..],
            &["watch-removal", "--help"],
            &["--background", "watch-removal"],
            &["watch-removal="],
            &["Watch-Removal"],
            &["watch"],
        ] {
            assert!(!handled(other), "{other:?}");
        }
    }

    #[test]
    fn a_test_build_does_not_get_the_real_places() {
        let error = places().expect_err("a test build reached the real places");
        assert_eq!(
            error.to_string(),
            "this build of Toolcrab has no removal watcher"
        );
    }

    #[test]
    fn only_a_release_build_with_a_start_at_login_reaches_the_watcher() {
        let limited = Support::Limited("platform.limited.any");
        for (support, development, may) in [
            (Support::Available, false, true),
            (limited, false, true),
            (Support::Absent, false, false),
            (Support::Available, true, false),
            (limited, true, false),
            (Support::Absent, true, false),
        ] {
            assert_eq!(
                may_reach_the_watcher(support, development).is_ok(),
                may,
                "{support:?}, development: {development}"
            );
        }
    }

    #[test]
    fn the_command_does_not_start_the_app() {
        assert_eq!(crate::cli::app_start(&[COMMAND.to_string()]), None);
    }

    #[test]
    fn a_stranded_copy_is_told_from_none_and_from_a_place_that_cannot_be_read() {
        let folder = toolcrab_core::testing::TempDir::new("removal-watcher-stranded");
        let app = folder.path().join(bundle::APP_NAME);
        assert_eq!(stranded(&app), Lookup::Nothing, "an empty folder");
        assert_eq!(
            stranded(&folder.path().join("no/such").join(bundle::APP_NAME)),
            Lookup::Nothing,
            "no folder"
        );

        let aside = bundle::hidden(&app);
        std::fs::create_dir(&aside).unwrap();
        assert_eq!(stranded(&app), Lookup::Found(aside), "moved aside");
        std::fs::create_dir(&app).unwrap();
        assert_eq!(stranded(&app), Lookup::Nothing, "the app is at its place");

        let refused = folder.path().join(format!("{}.app", "a".repeat(250)));
        assert_eq!(
            stranded(&refused),
            Lookup::Unreadable,
            "the system refuses the hidden name, which is too long"
        );
    }
}
