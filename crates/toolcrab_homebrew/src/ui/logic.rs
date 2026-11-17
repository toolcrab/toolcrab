//! What the section shows, as plain data: the filter and search, the row order, the version
//! and time texts, the confirmation questions and the narrow section's height. Pure.

use std::time::Duration;

use crate::service::brew::{Action, Kind};
use crate::service::parse::Package;
use crate::service::{Operation, Phase};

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

    pub fn label(self) -> &'static str {
        match self {
            Filter::All => "All",
            Filter::Outdated => "Outdated",
            Filter::Formulae => "Formulae",
            Filter::Casks => "Casks",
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

pub const UP_TO_DATE: &str = "Everything is up to date.";
pub const NOT_INSTALLED: &str = "Homebrew is not installed.";
pub const BREW_URL: &str = "https://brew.sh";
pub const NOTHING_MATCHES: &str = "No package matches.";
pub const WAITING_TEXT: &str = "Reading Homebrew…";
pub const SEARCH_PLACEHOLDER: &str = "Search installed packages";

pub const ROW_HEIGHT: f32 = 30.0;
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
    format!("Show dependencies ({count})")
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
    format!("Updates {count}")
}

/// "Checked just now", "Checked 5 min ago", "Checked 3 h ago", "Checked 2 d ago".
pub fn checked_text(ago: Duration) -> String {
    let minutes = ago.as_secs() / 60;
    match minutes {
        0 => "Checked just now".into(),
        1..=59 => format!("Checked {minutes} min ago"),
        60..=1439 => format!("Checked {} h ago", minutes / 60),
        _ => format!("Checked {} d ago", minutes / 1440),
    }
}

/// `0:07`, `12:34`, `1:02:03`.
pub fn elapsed_text(elapsed: Duration) -> String {
    let seconds = elapsed.as_secs();
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// The question asked before `action` runs.
pub fn question(action: &Action, count: usize) -> String {
    match action {
        Action::Upgrade { name, .. } => format!("Upgrade {name}?"),
        Action::UpgradeAll => match count {
            1 => "Upgrade 1 package?".into(),
            count => format!("Upgrade all {count} packages?"),
        },
        Action::Update => "Update Homebrew's package list?".into(),
    }
}

/// The confirm button's label.
pub fn confirm_label(action: &Action) -> &'static str {
    match action {
        Action::Upgrade { .. } | Action::UpgradeAll => "Upgrade",
        Action::Update => "Update",
    }
}

/// The status card's text after the title: running, done or why it failed.
pub fn result_text(operation: &Operation) -> String {
    match operation.phase {
        Phase::Running if operation.cancelling => "Cancelling…".into(),
        Phase::Running => "Running…".into(),
        Phase::Succeeded => "Done".into(),
        Phase::Cancelled => "Cancelled".into(),
        Phase::Failed { code: Some(code) } => format!("Failed (exit {code})"),
        Phase::Failed { code: None } => "Failed".into(),
    }
}

/// The narrow section's height: the header, the status card when there is one, then
/// `rows` rows (at least one, at most `VISIBLE_ROWS`; more scroll).
pub fn section_height(rows: usize, card: bool) -> f32 {
    let gap = toolcrab_ui::tokens::GAP;
    let card = if card { CARD_HEIGHT + gap } else { 0.0 };
    HEADER_HEIGHT + gap + card + rows.clamp(1, VISIBLE_ROWS) as f32 * ROW_HEIGHT
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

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
        assert_eq!(checked_text(min(10 * 1440)), "Checked 10 d ago");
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
        assert_eq!(question(&Action::UpgradeAll, 1), "Upgrade 1 package?");
        assert_eq!(question(&Action::UpgradeAll, 4), "Upgrade all 4 packages?");
        assert_eq!(
            question(&Action::Update, 0),
            "Update Homebrew's package list?"
        );
        assert_eq!(confirm_label(&one), "Upgrade");
        assert_eq!(confirm_label(&Action::Update), "Update");
        assert_eq!(updates_title(0), "Updates 0");
    }

    #[test]
    fn the_card_says_where_the_operation_is() {
        let mut operation = Operation {
            action: Action::Update,
            started: Instant::now(),
            ended: None,
            phase: Phase::Running,
            log: crate::service::Log::new(5),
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
        assert!(section_height(2, false) > section_height(1, false));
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
