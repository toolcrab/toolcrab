//! What the section shows, as plain data: the filter and search, the row order, the version
//! and time texts, the confirmation questions, the refusals and check errors, and the narrow
//! section's height. Pure; the texts are in the user's language unless a doc says otherwise.

use std::time::{Duration, Instant};

use toolcrab_ui::{i18n, t, tn};

use crate::service::brew::{Action, Kind};
use crate::service::parse::Package;
use crate::service::{CheckError, Operation, Phase, Refusal, RunFailure};

/// Which packages the wide list shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Filter {
    #[default]
    All,
    Outdated,
    Formulae,
    Casks,
}

impl Filter {
    pub const ALL: [Filter; 4] = [
        Filter::All,
        Filter::Outdated,
        Filter::Formulae,
        Filter::Casks,
    ];

    pub fn label(self) -> String {
        match self {
            Filter::All => t!("homebrew.filter.all"),
            Filter::Outdated => t!("homebrew.filter.outdated"),
            Filter::Formulae => t!("homebrew.filter.formulae"),
            Filter::Casks => t!("homebrew.filter.casks"),
        }
    }

    fn keeps(self, package: &Package) -> bool {
        match self {
            Filter::All => true,
            Filter::Outdated => package.outdated(),
            Filter::Formulae => package.kind == Kind::Formula,
            Filter::Casks => package.kind == Kind::Cask,
        }
    }
}

/// The commands' answer when nothing is outdated; never translated.
pub const UP_TO_DATE: &str = "Everything is up to date.";
pub const BREW_URL: &str = "https://brew.sh";

pub const ROW_HEIGHT: f32 = 30.0;
/// The narrow row: the name and tags on one line, the version under them.
pub const NARROW_ROW_HEIGHT: f32 = 40.0;
pub const HEADER_HEIGHT: f32 = 24.0;
/// The compact status card in the popover and the island.
pub const CARD_HEIGHT: f32 = 30.0;
pub const VISIBLE_ROWS: usize = 6;

/// Whether `filter` keeps `package` and its name contains `search` (lowercase, trimmed).
fn matches(package: &Package, filter: Filter, search: &str) -> bool {
    filter.keeps(package)
        && (search.is_empty()
            || package.name.to_lowercase().contains(search)
            || package.full_name.to_lowercase().contains(search))
}

/// The packages `filter` keeps whose name contains `search` (any case, trimmed), dependencies
/// only with `dependencies`: outdated first, then by name.
pub fn visible<'a>(
    packages: &'a [Package],
    filter: Filter,
    search: &str,
    dependencies: bool,
) -> Vec<&'a Package> {
    let search = search.trim().to_lowercase();
    let mut rows: Vec<&Package> = packages
        .iter()
        .filter(|package| dependencies || !package.dependency)
        .filter(|package| matches(package, filter, &search))
        .collect();
    rows.sort_by(|a, b| {
        b.outdated()
            .cmp(&a.outdated())
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.kind.name().cmp(b.kind.name()))
    });
    rows
}

/// The dependencies `filter` and `search` keep: the rows "Show dependencies" adds.
pub fn dependency_count(packages: &[Package], filter: Filter, search: &str) -> usize {
    let search = search.trim().to_lowercase();
    packages
        .iter()
        .filter(|package| package.dependency && matches(package, filter, &search))
        .count()
}

/// "Show dependencies (3)".
pub fn dependencies_label(count: usize) -> String {
    t!(
        "homebrew.filter.dependencies",
        count = i18n::count(count as u64)
    )
}

/// `1.9 → 2.0` while outdated, else the installed version.
pub fn version_text(package: &Package) -> String {
    match &package.latest {
        Some(latest) if !package.installed.is_empty() => {
            format!("{} → {latest}", package.installed)
        }
        Some(latest) => format!("→ {latest}"),
        None => package.installed.clone(),
    }
}

/// "Updates 3".
pub fn updates_title(count: usize) -> String {
    t!("homebrew.header.updates", count = i18n::count(count as u64))
}

/// "Checked just now", "Checked 5 min ago", "Checked 3 h ago", "Checked 2 d ago".
pub fn checked_text(ago: Duration) -> String {
    t!("homebrew.header.checked", ago = i18n::ago(ago.as_secs()))
}

/// `0:07`, `12:34`, `1:02:03`: whole seconds passed.
pub fn elapsed_text(elapsed: Duration) -> String {
    i18n::clock(Duration::from_secs(elapsed.as_secs()))
}

/// The question asked before `action` runs; `count` is what Upgrade all would upgrade.
pub fn question(action: &Action, count: usize) -> String {
    match action {
        Action::Upgrade { name, .. } => t!("homebrew.confirm.upgrade", name = name),
        Action::UpgradeAll => tn!("homebrew.confirm.upgrade_all", count as u64),
        Action::Update => t!("homebrew.confirm.update"),
    }
}

/// The confirm button's label.
pub fn confirm_label(action: &Action) -> String {
    match action {
        Action::Upgrade { .. } | Action::UpgradeAll => t!("homebrew.action.upgrade"),
        Action::Update => t!("homebrew.action.update"),
    }
}

/// The status card's title.
pub fn action_title(action: &Action) -> String {
    match action {
        Action::Upgrade { name, .. } => t!("homebrew.card.upgrading", name = name),
        Action::UpgradeAll => t!("homebrew.card.upgrading_all"),
        Action::Update => t!("homebrew.card.updating"),
    }
}

/// The status card's text after the title: running, done or why it failed.
pub fn result_text(operation: &Operation) -> String {
    match operation.phase {
        Phase::Running if operation.cancelling => t!("homebrew.card.cancelling"),
        Phase::Running => t!("homebrew.card.running"),
        Phase::Succeeded => t!("homebrew.card.done"),
        Phase::Cancelled => t!("homebrew.card.cancelled"),
        Phase::Failed { code: Some(code) } => t!("homebrew.card.failed_exit", code = code),
        Phase::Failed { code: None } => t!("homebrew.card.failed"),
    }
}

/// Why an action did not start, as the card says it; the commands answer with the refusal's
/// English `Display` instead.
pub fn refusal_text(refusal: &Refusal) -> String {
    match refusal {
        Refusal::NotInstalled => t!("homebrew.refusal.not_installed"),
        Refusal::Busy => t!("homebrew.refusal.busy"),
        Refusal::BadName(name) => t!("homebrew.refusal.bad_name", name = name),
        Refusal::Pinned(name) => t!("homebrew.refusal.pinned", name = name),
    }
}

/// The line after the log when brew could not run, as the section says it; the log's Copy
/// carries the English `Display` instead.
pub fn failure_text(failure: &RunFailure) -> String {
    match failure {
        RunFailure::NotFound => t!("homebrew.failure.not_found"),
        RunFailure::Spawn(error) => t!("homebrew.failure.spawn", error = error),
    }
}

/// Why the last check failed, as the section says it; the commands answer with the error's
/// English `Display` instead. brew's own lines (`detail`) are shown as brew printed them.
pub fn check_error_text(error: &CheckError) -> String {
    match error {
        CheckError::Run(error) => t!("homebrew.check_error.run", error = error),
        CheckError::TimedOut { command, seconds } => tn!(
            "homebrew.check_error.timed_out",
            *seconds,
            command = command
        ),
        CheckError::Failed {
            command,
            code,
            detail,
        } => match (code, detail.is_empty()) {
            (Some(code), true) => t!(
                "homebrew.check_error.failed_exit",
                command = command,
                code = code
            ),
            (Some(code), false) => t!(
                "homebrew.check_error.failed_exit_detail",
                command = command,
                code = code,
                detail = detail
            ),
            (None, true) => t!("homebrew.check_error.failed_signal", command = command),
            (None, false) => t!(
                "homebrew.check_error.failed_signal_detail",
                command = command,
                detail = detail
            ),
        },
        CheckError::Unreadable(why) => t!("homebrew.check_error.unreadable", detail = why),
    }
}

/// The tag of a package's kind.
pub fn kind_label(kind: Kind) -> String {
    match kind {
        Kind::Formula => t!("homebrew.row.formula"),
        Kind::Cask => t!("homebrew.row.cask"),
    }
}

/// "… 12 earlier lines not kept", the log's first line once lines were dropped.
pub fn dropped_text(dropped: usize) -> String {
    tn!("homebrew.log.dropped", dropped as u64)
}

/// A row of the operation's log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogRow {
    /// "… N earlier lines not kept".
    Dropped,
    /// The output line numbered `n` (`Log::first_number`).
    Line(usize),
    Failure,
}

/// The log's rows in order, each keyed with the operation's start too.
pub fn log_keys(operation: &Operation) -> Vec<(Instant, LogRow)> {
    let log = &operation.log;
    (log.dropped > 0)
        .then_some(LogRow::Dropped)
        .into_iter()
        .chain((log.first_number()..log.first_number() + log.len()).map(LogRow::Line))
        .chain(operation.failure.is_some().then_some(LogRow::Failure))
        .map(|row| (operation.started, row))
        .collect()
}

/// The narrow section's height: the header, the status card when there is one, then
/// `rows` rows (at least one, at most `VISIBLE_ROWS`; more scroll).
pub fn section_height(rows: usize, card: bool) -> f32 {
    use toolcrab_ui::tokens;
    let gap = tokens::GAP;
    let card = if card { CARD_HEIGHT + gap } else { 0.0 };
    let rows = rows.clamp(1, VISIBLE_ROWS) as f32;
    HEADER_HEIGHT + gap + card + rows * NARROW_ROW_HEIGHT + (rows - 1.0) * tokens::ROW_GAP
}

#[cfg(test)]
mod tests {
    use super::*;

    fn package(name: &str, kind: Kind, latest: Option<&str>) -> Package {
        Package {
            name: name.into(),
            full_name: name.into(),
            kind,
            installed: "1.0".into(),
            latest: latest.map(str::to_string),
            pinned: false,
            desc: None,
            dependency: false,
        }
    }

    fn names(rows: Vec<&Package>) -> Vec<&str> {
        rows.into_iter().map(|p| p.name.as_str()).collect()
    }

    #[test]
    fn the_get_homebrew_link_is_a_url_the_linux_opener_takes() {
        assert!(toolcrab_platform::linux::files::has_scheme(BREW_URL));
        assert!(BREW_URL.starts_with("https://"));
    }

    fn sample() -> Vec<Package> {
        vec![
            package("zip-tool", Kind::Formula, None),
            package("Viewer", Kind::Cask, Some("2.0")),
            package("alpha", Kind::Formula, None),
            package("fetcher", Kind::Formula, Some("1.1")),
            package("beta-app", Kind::Cask, None),
        ]
    }

    #[test]
    fn outdated_come_first_then_by_name_in_any_case() {
        assert_eq!(
            names(visible(&sample(), Filter::All, "", true)),
            ["fetcher", "Viewer", "alpha", "beta-app", "zip-tool"]
        );
        assert!(visible(&[], Filter::All, "", true).is_empty());
    }

    #[test]
    fn each_filter_keeps_its_kind_of_package() {
        let all = sample();
        assert_eq!(
            names(visible(&all, Filter::Outdated, "", true)),
            ["fetcher", "Viewer"]
        );
        assert_eq!(
            names(visible(&all, Filter::Formulae, "", true)),
            ["fetcher", "alpha", "zip-tool"]
        );
        assert_eq!(
            names(visible(&all, Filter::Casks, "", true)),
            ["Viewer", "beta-app"]
        );
        let current: Vec<Package> = all.into_iter().filter(|p| !p.outdated()).collect();
        assert!(visible(&current, Filter::Outdated, "", true).is_empty());
    }

    #[test]
    fn search_matches_part_of_the_name_trimmed_in_any_case() {
        let all = sample();
        assert_eq!(names(visible(&all, Filter::All, "VIEW", true)), ["Viewer"]);
        assert_eq!(
            names(visible(&all, Filter::All, "  et ", true)),
            ["fetcher", "beta-app"]
        );
        assert_eq!(names(visible(&all, Filter::Casks, "a", true)), ["beta-app"]);
        assert!(visible(&all, Filter::All, "nothing-like-it", true).is_empty());
        assert_eq!(
            visible(&all, Filter::All, "   ", true).len(),
            5,
            "blank is no search"
        );
        let mut tap = package("tool", Kind::Formula, None);
        tap.full_name = "some-user/some-tap/tool".into();
        assert_eq!(
            names(visible(&[tap], Filter::All, "some-tap", true)),
            ["tool"]
        );
    }

    fn with_dependencies() -> Vec<Package> {
        let mut all = sample();
        for (name, latest) in [("libfoo", Some("2.1")), ("libbar", None), ("zlib-ng", None)] {
            let mut dependency = package(name, Kind::Formula, latest);
            dependency.dependency = true;
            all.push(dependency);
        }
        all
    }

    #[test]
    fn dependencies_are_hidden_until_asked_for_and_counted_meanwhile() {
        let all = with_dependencies();
        assert_eq!(
            names(visible(&all, Filter::All, "", false)),
            ["fetcher", "Viewer", "alpha", "beta-app", "zip-tool"]
        );
        assert_eq!(dependency_count(&all, Filter::All, ""), 3);
        assert_eq!(
            names(visible(&all, Filter::All, "", true)),
            [
                "fetcher", "libfoo", "Viewer", "alpha", "beta-app", "libbar", "zip-tool", "zlib-ng"
            ],
            "shown, sorted in among the others"
        );
        assert_eq!(
            names(visible(&all, Filter::Outdated, "", false)),
            ["fetcher", "Viewer"]
        );
        assert_eq!(dependency_count(&all, Filter::Outdated, ""), 1);
        assert_eq!(
            dependency_count(&all, Filter::Casks, ""),
            0,
            "casks never are"
        );
        assert_eq!(
            dependency_count(&sample(), Filter::All, ""),
            0,
            "none at all"
        );
    }

    #[test]
    fn the_dependency_count_follows_the_search() {
        let all = with_dependencies();
        assert_eq!(dependency_count(&all, Filter::All, " LIB "), 3);
        assert_eq!(dependency_count(&all, Filter::All, "foo"), 1);
        assert_eq!(dependency_count(&all, Filter::All, "fetch"), 0);
        assert_eq!(
            names(visible(&all, Filter::All, "lib", false)),
            Vec::<&str>::new(),
            "only dependencies match: nothing until shown"
        );
        assert_eq!(
            names(visible(&all, Filter::All, "lib", true)),
            ["libfoo", "libbar", "zlib-ng"]
        );
        assert_eq!(
            dependency_count(&all, Filter::All, "   "),
            3,
            "blank is no search"
        );
        let only: Vec<Package> = all.into_iter().filter(|p| p.dependency).collect();
        assert!(visible(&only, Filter::All, "", false).is_empty());
        assert_eq!(dependency_count(&only, Filter::Formulae, ""), 3);
        assert_eq!(dependencies_label(0), "Show dependencies (0)");
        assert_eq!(dependencies_label(12), "Show dependencies (12)");
    }

    #[test]
    fn a_formula_and_a_cask_of_one_name_keep_a_stable_order() {
        let twins = vec![
            package("twin", Kind::Formula, None),
            package("twin", Kind::Cask, None),
        ];
        let rows = visible(&twins, Filter::All, "", true);
        assert_eq!((rows[0].kind, rows[1].kind), (Kind::Cask, Kind::Formula));
    }

    #[test]
    fn versions_show_the_step_or_the_installed_one() {
        let mut fetcher = package("fetcher", Kind::Formula, Some("1.1"));
        assert_eq!(version_text(&fetcher), "1.0 → 1.1");
        fetcher.installed.clear();
        assert_eq!(version_text(&fetcher), "→ 1.1");
        assert_eq!(version_text(&package("a", Kind::Cask, None)), "1.0");
    }

    #[test]
    fn checked_times_read_in_minutes_hours_and_days() {
        let min = |m: u64| Duration::from_secs(m * 60);
        assert_eq!(checked_text(Duration::ZERO), "Checked just now");
        assert_eq!(checked_text(Duration::from_secs(59)), "Checked just now");
        assert_eq!(checked_text(min(1)), "Checked 1 min ago");
        assert_eq!(checked_text(min(59)), "Checked 59 min ago");
        assert_eq!(checked_text(min(60)), "Checked 1 h ago");
        assert_eq!(checked_text(min(1439)), "Checked 23 h ago");
        assert_eq!(checked_text(min(1440)), "Checked 1 d ago");
        assert_eq!(checked_text(min(2 * 1440)), "Checked 2 d ago");
        assert_eq!(checked_text(min(10 * 1440)), "Checked 10 d ago");
        assert_eq!(checked_text(min(400 * 1440)), "Checked 400 d ago");
    }

    #[test]
    fn elapsed_times_have_minutes_and_seconds_and_hours_when_needed() {
        assert_eq!(elapsed_text(Duration::ZERO), "0:00");
        assert_eq!(elapsed_text(Duration::from_millis(7_900)), "0:07");
        assert_eq!(elapsed_text(Duration::from_secs(754)), "12:34");
        assert_eq!(elapsed_text(Duration::from_secs(3599)), "59:59");
        assert_eq!(elapsed_text(Duration::from_secs(3600)), "1:00:00");
        assert_eq!(elapsed_text(Duration::from_secs(3723)), "1:02:03");
    }

    #[test]
    fn every_action_asks_its_own_question() {
        let one = Action::Upgrade {
            name: "fetcher".into(),
            kind: Kind::Formula,
        };
        assert_eq!(question(&one, 9), "Upgrade fetcher?");
        assert_eq!(question(&Action::UpgradeAll, 0), "Upgrade all 0 packages?");
        assert_eq!(question(&Action::UpgradeAll, 1), "Upgrade 1 package?");
        assert_eq!(question(&Action::UpgradeAll, 2), "Upgrade all 2 packages?");
        assert_eq!(
            question(&Action::UpgradeAll, 125),
            "Upgrade all 125 packages?"
        );
        assert_eq!(
            question(&Action::Update, 0),
            "Update Homebrew's package list?"
        );
        assert_eq!(confirm_label(&one), "Upgrade");
        assert_eq!(confirm_label(&Action::UpgradeAll), "Upgrade");
        assert_eq!(confirm_label(&Action::Update), "Update");
        assert_eq!(updates_title(0), "Updates 0");
        assert_eq!(updates_title(17), "Updates 17");
    }

    #[test]
    fn the_card_titles_name_the_action() {
        let cask = Action::Upgrade {
            name: "viewer-app".into(),
            kind: Kind::Cask,
        };
        assert_eq!(action_title(&cask), "Upgrading viewer-app");
        assert_eq!(action_title(&Action::UpgradeAll), "Upgrading all packages");
        assert_eq!(action_title(&Action::Update), "Updating Homebrew");
    }

    #[test]
    fn filters_kinds_and_dropped_lines_read_in_english() {
        let labels: Vec<String> = Filter::ALL.iter().map(|filter| filter.label()).collect();
        assert_eq!(labels, ["All", "Outdated", "Formulae", "Casks"]);
        assert_eq!(kind_label(Kind::Formula), "formula");
        assert_eq!(kind_label(Kind::Cask), "cask");
        assert_eq!(dropped_text(1), "… 1 earlier line not kept");
        assert_eq!(dropped_text(2), "… 2 earlier lines not kept");
        assert_eq!(dropped_text(500), "… 500 earlier lines not kept");
    }

    #[test]
    fn the_commands_keep_their_up_to_date_text() {
        assert_eq!(UP_TO_DATE, "Everything is up to date.");
        assert_eq!(t!("homebrew.list.up_to_date"), UP_TO_DATE);
    }

    #[test]
    fn refusals_read_as_sentences_in_the_ui_and_unchanged_for_the_commands() {
        for (refusal, ui, command) in [
            (
                Refusal::NotInstalled,
                "Homebrew is not installed. Get it at brew.sh.",
                "Homebrew is not installed (https://brew.sh)",
            ),
            (
                Refusal::Busy,
                "Wait until the running Homebrew task ends.",
                "wait until the running Homebrew task ends",
            ),
            (
                Refusal::BadName("a b".into()),
                "“a b” is not a Homebrew package name.",
                "`a b` is not a Homebrew package name",
            ),
            (
                Refusal::Pinned("lang@3".into()),
                "lang@3 is pinned. Unpin it in Terminal first.",
                "lang@3 is pinned; unpin it in Terminal first",
            ),
        ] {
            assert_eq!(refusal_text(&refusal), ui);
            assert_eq!(refusal.to_string(), command);
        }
    }

    #[test]
    fn check_errors_read_as_sentences_in_the_ui_and_unchanged_for_the_commands() {
        let failed = |code, detail: &str| CheckError::Failed {
            command: "outdated".into(),
            code,
            detail: detail.into(),
        };
        let timed_out = |seconds| CheckError::TimedOut {
            command: "info".into(),
            seconds,
        };
        for (error, ui, command) in [
            (
                CheckError::Run("No such file".into()),
                "Could not run brew: No such file",
                "could not run brew: No such file",
            ),
            (
                timed_out(0),
                "“brew info” took longer than 0 seconds.",
                "`brew info` took longer than 0 s",
            ),
            (
                timed_out(1),
                "“brew info” took longer than 1 second.",
                "`brew info` took longer than 1 s",
            ),
            (
                timed_out(2),
                "“brew info” took longer than 2 seconds.",
                "`brew info` took longer than 2 s",
            ),
            (
                timed_out(60),
                "“brew info” took longer than 60 seconds.",
                "`brew info` took longer than 60 s",
            ),
            (
                failed(Some(1), ""),
                "“brew outdated” failed with exit code 1.",
                "`brew outdated` failed (exit 1)",
            ),
            (
                failed(Some(1), "Error: no network"),
                "“brew outdated” failed with exit code 1: Error: no network",
                "`brew outdated` failed (exit 1): Error: no network",
            ),
            (
                failed(None, ""),
                "“brew outdated” was stopped by a signal.",
                "`brew outdated` failed (a signal)",
            ),
            (
                failed(None, "Killed"),
                "“brew outdated” was stopped by a signal: Killed",
                "`brew outdated` failed (a signal): Killed",
            ),
            (
                CheckError::Unreadable("`brew info` printed no valid JSON: eof".into()),
                "Could not read Homebrew's answer: `brew info` printed no valid JSON: eof",
                "`brew info` printed no valid JSON: eof",
            ),
        ] {
            assert_eq!(check_error_text(&error), ui, "{error:?}");
            assert_eq!(error.to_string(), command, "{error:?}");
        }
    }

    #[test]
    fn a_run_failure_reads_in_the_ui_and_copies_as_the_english_transcript() {
        let mut operation = Operation {
            action: Action::Update,
            started: Instant::now(),
            ended: None,
            phase: Phase::Failed { code: None },
            log: crate::service::Log::new(5),
            failure: None,
            cancelling: false,
            needs_terminal: false,
        };
        assert_eq!(operation.transcript(), "", "nothing yet");
        operation.failure = Some(RunFailure::NotFound);
        assert_eq!(operation.transcript(), "brew was not found.");
        assert_eq!(failure_text(&RunFailure::NotFound), "brew was not found.");
        operation.log.push("==> Updating".into());
        operation.failure = Some(RunFailure::Spawn("No such file".into()));
        assert_eq!(
            operation.transcript(),
            "==> Updating\nCould not run brew: No such file",
            "the failure goes after the lines"
        );
        for error in ["", "No such file", &"x".repeat(300), "%{error}"] {
            let failure = RunFailure::Spawn(error.into());
            assert_eq!(
                failure_text(&failure),
                format!("Could not run brew: {error}")
            );
            assert_eq!(failure.to_string(), format!("Could not run brew: {error}"));
        }
        for language in toolcrab_ui::i18n::LANGUAGES {
            let text = toolcrab_ui::i18n::text_in(
                language.code,
                "homebrew.failure.spawn",
                &[("error", &"E")],
            );
            assert!(
                text.contains("brew") && text.contains('E'),
                "{}: {text}",
                language.code
            );
        }
    }

    #[test]
    fn log_keys_name_each_line_by_its_number_and_follow_the_cap() {
        let mut operation = Operation {
            action: Action::Update,
            started: Instant::now(),
            ended: None,
            phase: Phase::Running,
            log: crate::service::Log::new(3),
            failure: None,
            cancelling: false,
            needs_terminal: false,
        };
        let rows = |operation: &Operation| -> Vec<LogRow> {
            let keys = log_keys(operation);
            assert!(
                keys.iter()
                    .all(|(started, _)| *started == operation.started)
            );
            keys.into_iter().map(|(_, row)| row).collect()
        };
        assert_eq!(rows(&operation), [], "nothing yet");
        operation.failure = Some(RunFailure::NotFound);
        assert_eq!(rows(&operation), [LogRow::Failure], "only the failure");
        operation.failure = None;
        // The same text twice is two rows.
        for _ in 0..3 {
            operation.log.push("same".into());
        }
        assert_eq!(
            rows(&operation),
            (0..3).map(LogRow::Line).collect::<Vec<_>>()
        );
        // At the cap: the first drop brings the header, the kept lines keep their numbers.
        operation.log.push("4th".into());
        let after_one = [
            LogRow::Dropped,
            LogRow::Line(1),
            LogRow::Line(2),
            LogRow::Line(3),
        ];
        assert_eq!(rows(&operation), after_one);
        for _ in 0..5 {
            operation.log.push("more".into());
        }
        operation.failure = Some(RunFailure::NotFound);
        let mut expected = vec![LogRow::Dropped];
        expected.extend((6..9).map(LogRow::Line));
        expected.push(LogRow::Failure);
        assert_eq!(rows(&operation), expected);
        // Cleared: new lines get new numbers, so they never pass for the cleared ones.
        operation.log.clear();
        operation.failure = None;
        assert_eq!(rows(&operation), []);
        operation.log.push("again".into());
        assert_eq!(rows(&operation), [LogRow::Line(9)]);
        assert_eq!(operation.log.numbered(9), Some("again"));
        assert_eq!(operation.log.numbered(8), None);
        assert_eq!(operation.log.numbered(10), None);
    }

    #[test]
    fn the_card_says_where_the_operation_is() {
        let mut operation = Operation {
            action: Action::Update,
            started: Instant::now(),
            ended: None,
            phase: Phase::Running,
            log: crate::service::Log::new(5),
            failure: None,
            cancelling: false,
            needs_terminal: false,
        };
        assert_eq!(result_text(&operation), "Running…");
        operation.cancelling = true;
        assert_eq!(result_text(&operation), "Cancelling…");
        for (phase, text) in [
            (Phase::Succeeded, "Done"),
            (Phase::Cancelled, "Cancelled"),
            (Phase::Failed { code: Some(1) }, "Failed (exit 1)"),
            (Phase::Failed { code: None }, "Failed"),
        ] {
            operation.phase = phase;
            assert_eq!(result_text(&operation), text);
        }
    }

    #[test]
    fn the_narrow_height_counts_one_to_six_rows_and_the_card() {
        assert_eq!(section_height(0, false), section_height(1, false));
        assert_eq!(
            section_height(2, false) - section_height(1, false),
            NARROW_ROW_HEIGHT + toolcrab_ui::tokens::ROW_GAP
        );
        assert_eq!(
            section_height(1, false),
            HEADER_HEIGHT + toolcrab_ui::tokens::GAP + NARROW_ROW_HEIGHT
        );
        assert_eq!(
            section_height(VISIBLE_ROWS, false),
            section_height(VISIBLE_ROWS + 30, false)
        );
        assert_eq!(
            section_height(3, true) - section_height(3, false),
            CARD_HEIGHT + toolcrab_ui::tokens::GAP
        );
    }
}
