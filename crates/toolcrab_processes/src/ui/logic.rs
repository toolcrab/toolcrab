//! What the section and the CLI show, as plain data: the row texts (in the UI language), the
//! CLI tables (English), and rows that hold their place while the pointer is over the list.
//! Pure.

use std::collections::HashMap;
use std::hash::Hash;

use toolcrab_core::fault::Cause;
use toolcrab_ui::i18n::{bytes as format_bytes, text_in};
use toolcrab_ui::{key, t};

use crate::service::list::{Port, Row, Sort};
use crate::service::stop::{Reason, StopFlow};

/// Sub-views of the section.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum View {
    #[default]
    Ports,
    Processes,
}

impl View {
    pub fn parse(text: Option<&str>) -> Self {
        match text {
            Some("processes") => View::Processes,
            _ => View::Ports,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            View::Ports => "ports",
            View::Processes => "processes",
        }
    }
}

pub const ROW_HEIGHT: f32 = 30.0;
pub const SWITCH_HEIGHT: f32 = 24.0;
pub const VISIBLE_ROWS: usize = 8;
/// The CLI's text for no listening port.
pub const EMPTY_PORTS: &str = "None of your processes listens on a TCP port.";

/// The switch button of `view`.
pub fn view_label(view: View) -> String {
    match view {
        View::Ports => t!("processes.view.ports"),
        View::Processes => t!("processes.view.processes"),
    }
}

/// The sort button while the list is sorted by `sort`.
pub fn sort_label(sort: Sort) -> String {
    match sort {
        Sort::Cpu => t!("processes.sort.cpu"),
        Sort::Memory => t!("processes.sort.memory"),
    }
}

/// The sort button's tooltip: what a click sorts by.
pub fn sort_tooltip(next: Sort) -> String {
    match next {
        Sort::Cpu => t!("processes.sort.to_cpu"),
        Sort::Memory => t!("processes.sort.to_memory"),
    }
}

/// The filter field's placeholder in `view`.
pub fn placeholder(view: View) -> String {
    match view {
        View::Ports => t!("processes.filter.ports"),
        View::Processes => t!("processes.filter.processes"),
    }
}

/// The list's text when `view` has no row.
pub fn empty_text(view: View) -> String {
    match view {
        View::Ports => t!("processes.empty.ports"),
        View::Processes => t!("processes.empty.processes"),
    }
}

/// Why a stop was refused or failed, for the row.
///
/// Decision record: `docs/adr/0140-failures-say-why-in-the-apps-language.md`.
pub fn reason_label(reason: &Reason) -> String {
    reason_label_in(&toolcrab_ui::i18n::locale(), reason)
}

/// [`reason_label`] in the language `locale`.
fn reason_label_in(locale: &str, reason: &Reason) -> String {
    let text = |key| text_in(locale, key, &[]);
    match reason {
        Reason::System(pid) => text_in(locale, key!("processes.reason.system"), &[("pid", pid)]),
        Reason::Ourselves => text(key!("processes.reason.ourselves")),
        Reason::OurParent => text(key!("processes.reason.our_parent")),
        Reason::NotYours => text(key!("processes.reason.not_yours")),
        Reason::Protected(name) => text_in(
            locale,
            key!("processes.reason.protected"),
            &[("name", name)],
        ),
        Reason::Ended => text(key!("processes.reason.ended")),
        Reason::Failed(fault) if fault.cause == Cause::NoPermission => {
            text(key!("processes.reason.no_permission"))
        }
        Reason::Failed(_) => {
            let why = toolcrab_ui::fault::reason_in(locale, Cause::Other);
            text_in(locale, key!("processes.reason.failed"), &[("reason", &why)])
        }
        Reason::ParentsUnknown => text(key!("processes.reason.parents_unknown")),
        Reason::ForceNeeded => text(key!("processes.reason.force_needed")),
        Reason::SurvivedForce => text(key!("processes.reason.survived_force")),
    }
}

/// The text beside Force stop: why the polite stop could not be sent, or that it did not end it.
pub fn force_offer_text(name: &str, unsent: Option<&Reason>) -> String {
    match unsent {
        Some(reason) => reason_label(reason),
        None => t!("processes.stop.still_running", name = name),
    }
}

/// The inline confirm's question: "Stop node (pid 123)?", or with `force` "Force stop …".
pub fn stop_question(name: &str, pid: i32, force: bool) -> String {
    if force {
        t!("processes.stop.confirm_force", name = name, pid = pid)
    } else {
        t!("processes.stop.confirm", name = name, pid = pid)
    }
}

/// The section's height for `rows` rows (at least one, at most [`VISIBLE_ROWS`]; more scroll).
pub fn section_height(rows: usize) -> f32 {
    let gap = toolcrab_ui::tokens::GAP;
    let shown = rows.clamp(1, VISIBLE_ROWS);
    SWITCH_HEIGHT + gap + toolcrab_ui::tokens::SEARCH_HEIGHT + gap + shown as f32 * ROW_HEIGHT
}

/// `12%`, `0.4%`, `—` before the second reading.
pub fn cpu_text(percent: Option<f64>) -> String {
    match percent {
        None => "—".into(),
        Some(percent) if percent < 9.95 => format!("{percent:.1}%"),
        Some(percent) => format!("{percent:.0}%"),
    }
}

/// The port row's title: `3000 · node · shop`.
pub fn port_title(port: &Port) -> String {
    match port.folder() {
        Some(folder) => format!("{} · {} · {folder}", port.port, port.name),
        None => format!("{} · {}", port.port, port.name),
    }
}

/// The port row's tooltip: the addresses, the pid and the full working directory.
pub fn port_tooltip(port: &Port) -> String {
    let addresses = port.addresses.join(", ");
    match &port.cwd {
        Some(cwd) => t!(
            "processes.port.tooltip_folder",
            name = port.name,
            addresses = addresses,
            pid = port.pid,
            folder = cwd
        ),
        None => t!(
            "processes.port.tooltip",
            name = port.name,
            addresses = addresses,
            pid = port.pid
        ),
    }
}

/// The process row's tooltip: the pid and the executable's path.
pub fn process_tooltip(row: &Row) -> String {
    match &row.path {
        Some(path) => t!("processes.row.tooltip_path", pid = row.pid, path = path),
        None => t!("processes.row.tooltip", pid = row.pid),
    }
}

/// The process row's title: the name, with the process count of an app that has helpers.
pub fn row_title(row: &Row) -> String {
    if row.count > 1 {
        format!("{} ({})", row.name, row.count)
    } else {
        row.name.clone()
    }
}

/// The CLI table of `processes.list`.
pub fn process_table(rows: &[Row]) -> String {
    let mut text = format!("{:>7}  {:>6}  {:>9}  NAME\n", "PID", "CPU", "MEMORY");
    for row in rows {
        text.push_str(&format!(
            "{:>7}  {:>6}  {:>9}  {}\n",
            row.pid,
            cpu_text(row.cpu_percent),
            format_bytes(row.resident),
            row_title(row)
        ));
    }
    text.trim_end().to_string()
}

/// `text` cut to `width` characters, ending in `…` when cut.
fn clip(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        return text.into();
    }
    let mut cut: String = text.chars().take(width - 1).collect();
    cut.push('…');
    cut
}

/// The CLI table of `processes.ports`.
pub fn port_table(ports: &[Port]) -> String {
    if ports.is_empty() {
        return EMPTY_PORTS.into();
    }
    let mut text = format!(
        "{:>5}  {:>7}  {:<16}  {:<20}  ADDRESS\n",
        "PORT", "PID", "NAME", "FOLDER"
    );
    for port in ports {
        text.push_str(&format!(
            "{:>5}  {:>7}  {:<16}  {:<20}  {}\n",
            port.port,
            port.pid,
            clip(&port.name, 16),
            clip(port.folder().unwrap_or("-"), 20),
            port.addresses.join(", ")
        ));
    }
    text.trim_end().to_string()
}

/// The rows to draw. While `held` the shown rows keep their places: each takes its fresh values, a
/// row that is gone stays (marked `true`), and new rows wait. Otherwise the fresh rows, as they
/// come.
pub fn hold<T: Clone, K: Eq + Hash>(
    shown: &[(T, bool)],
    fresh: Vec<T>,
    key: impl Fn(&T) -> K,
    held: bool,
) -> Vec<(T, bool)> {
    if !held || shown.is_empty() {
        return fresh.into_iter().map(|row| (row, false)).collect();
    }
    let mut by_key = HashMap::with_capacity(fresh.len());
    for row in &fresh {
        by_key.entry(key(row)).or_insert(row);
    }
    shown
        .iter()
        .map(|(old, _)| match by_key.get(&key(old)) {
            Some(row) => ((*row).clone(), false),
            None => (old.clone(), true),
        })
        .collect()
}

/// Whether a row of `shown`, gone or not, belongs to one of the open `stops`. `run` gives the pid
/// and the start time of a row.
///
/// Decision record: `docs/adr/0090-process-lists-and-stop.md`.
pub fn shows_a_stop<T>(
    shown: &[(T, bool)],
    stops: &[StopFlow],
    run: impl Fn(&T) -> (i32, i64),
) -> bool {
    shown.iter().any(|(row, _)| {
        let run = run(row);
        stops.iter().any(|stop| (stop.pid, stop.started_us) == run)
    })
}

/// The index in `shown` of the one row that shows the stop of `run` (pid, start time): the row of
/// port `asked`, else the first row of the run. A row marked gone counts only when all rows of the
/// run are gone. `None` when the run has no row.
///
/// Decision record: `docs/adr/0096-section-and-row-layout.md`.
pub fn stop_row(shown: &[(Port, bool)], run: (i32, i64), asked: Option<u16>) -> Option<usize> {
    shown
        .iter()
        .enumerate()
        .filter(|(_, (port, _))| (port.pid, port.started_us) == run)
        .min_by_key(|(_, (port, gone))| (*gone, Some(port.port) != asked))
        .map(|(ix, _)| ix)
}

#[cfg(test)]
mod tests {
    use super::*;
    use toolcrab_core::fault::Fault;

    fn failed(cause: Cause) -> Reason {
        Reason::Failed(Fault {
            cause,
            reason: "Operation not permitted (os error 1)".into(),
        })
    }

    fn port(cwd: Option<&str>) -> Port {
        Port {
            port: 3000,
            addresses: vec!["127.0.0.1".into(), "::1".into()],
            pid: 123,
            name: "node".into(),
            started_us: 0,
            cwd: cwd.map(str::to_string),
        }
    }

    fn row(pid: i32, name: &str, count: usize) -> Row {
        Row {
            pid,
            started_us: 0,
            name: name.into(),
            cpu_percent: Some(12.345),
            resident: 3 * 1024 * 1024,
            count,
            path: None,
            app: None,
        }
    }

    #[test]
    fn a_port_row_names_the_folder_and_the_tooltip_the_path() {
        let shop = port(Some("/work/shop"));
        assert_eq!(port_title(&shop), "3000 · node · shop");
        assert_eq!(
            port_tooltip(&shop),
            "node on 127.0.0.1, ::1 (pid 123)\n/work/shop"
        );
        assert_eq!(port_title(&port(None)), "3000 · node");
        assert_eq!(
            port_tooltip(&port(None)),
            "node on 127.0.0.1, ::1 (pid 123)",
            "no working directory: no second line"
        );
        assert_eq!(
            port_title(&port(Some("/"))),
            "3000 · node",
            "the root has no folder name"
        );
    }

    #[test]
    fn a_process_row_tooltip_has_the_path_when_known() {
        let mut with_path = row(7, "node", 1);
        assert_eq!(process_tooltip(&with_path), "pid 7");
        with_path.path = Some("/usr/local/bin/node".into());
        assert_eq!(process_tooltip(&with_path), "pid 7\n/usr/local/bin/node");
    }

    #[test]
    fn the_confirm_asks_to_stop_or_to_force_stop() {
        assert_eq!(stop_question("node", 123, false), "Stop node (pid 123)?");
        assert_eq!(
            stop_question("node", 123, true),
            "Force stop node (pid 123)?"
        );
    }

    #[test]
    fn force_is_offered_with_why_the_polite_stop_did_not_go_or_did_not_work() {
        assert_eq!(force_offer_text("node", None), "node is still running.");
        assert_eq!(
            force_offer_text("node", Some(&Reason::ForceNeeded)),
            "It cannot be asked to close; only a force stop ends it."
        );
    }

    #[test]
    fn every_reason_reads_as_a_sentence_and_names_its_details() {
        let cases = [
            (
                Reason::System(1),
                "Pid 1 belongs to the system and is never stopped.",
            ),
            (
                Reason::Ourselves,
                "That is Toolcrab itself; quit it from its menu.",
            ),
            (
                Reason::OurParent,
                "That process started Toolcrab and is not stopped from here.",
            ),
            (Reason::NotYours, "That process belongs to another user."),
            (
                Reason::Protected("Dock".into()),
                "macOS needs Dock; it is never stopped from here.",
            ),
            (Reason::Ended, "This process has ended."),
            (
                failed(Cause::NoPermission),
                "Toolcrab is not allowed to stop this process. It belongs to another user or to \
                 the system, or it runs with higher rights.",
            ),
            (
                failed(Cause::Other),
                "The process was not stopped: something unexpected went wrong. Try again; the \
                 log says why.",
            ),
            (
                Reason::ParentsUnknown,
                "Toolcrab could not check whether this process started it, so nothing was \
                 stopped. Try again in a moment.",
            ),
            (
                Reason::ForceNeeded,
                "It cannot be asked to close; only a force stop ends it.",
            ),
            (
                Reason::SurvivedForce,
                "It is still running after a force stop.",
            ),
        ];
        for (reason, text) in cases {
            assert_eq!(reason_label(&reason), text);
        }
        assert_eq!(
            Reason::Ended.to_string(),
            "this process has ended",
            "the CLI keeps its own English text"
        );
    }

    #[test]
    fn a_failed_stop_says_its_cause_in_each_language_without_the_raw_error() {
        let shown = [
            failed(Cause::NoPermission),
            failed(Cause::Other),
            Reason::ParentsUnknown,
            Reason::Ended,
        ];
        for language in toolcrab_ui::i18n::LANGUAGES {
            let code = language.code;
            let texts = shown.each_ref().map(|reason| reason_label_in(code, reason));
            for (n, text) in texts.iter().enumerate() {
                for raw in ["os error", "not permitted", "%{", "processes."] {
                    assert!(!text.contains(raw), "{code}: {text}");
                }
                assert!(!texts[..n].contains(text), "{code}: {text} twice");
                assert!(
                    code == "en" || *text != reason_label_in("en", &shown[n]),
                    "{text} untranslated in {code}"
                );
            }
            let unexpected = toolcrab_ui::fault::reason_in(code, Cause::Other);
            assert!(texts[1].ends_with(&unexpected), "{code}: {}", texts[1]);
            for cause in [
                Cause::DiskFull,
                Cause::FileGone,
                Cause::Busy,
                Cause::TimedOut,
            ] {
                let text = reason_label_in(code, &failed(cause));
                assert_eq!(text, texts[1], "{code}: no sentence about files");
            }
        }
        for cause in Cause::ALL {
            assert_eq!(
                failed(cause).to_string(),
                "the process was not stopped: Operation not permitted (os error 1)",
                "agents and the CLI keep the detail"
            );
        }
    }

    #[test]
    fn each_view_and_sort_has_its_own_texts() {
        assert_eq!(view_label(View::Ports), "Ports");
        assert_eq!(view_label(View::Processes), "Processes");
        assert_eq!(sort_label(Sort::Cpu), "By CPU");
        assert_eq!(sort_label(Sort::Memory), "By memory");
        assert_eq!(sort_tooltip(Sort::Cpu), "Sort by CPU");
        assert_eq!(sort_tooltip(Sort::Memory), "Sort by memory");
        assert_eq!(placeholder(View::Ports), "Filter: port or name");
        assert_eq!(placeholder(View::Processes), "Filter: name or pid");
        assert_eq!(
            empty_text(View::Ports),
            EMPTY_PORTS,
            "UI and CLI agree in English"
        );
        assert_eq!(empty_text(View::Processes), "No process matches.");
    }

    #[test]
    fn cpu_shows_a_decimal_below_ten() {
        assert_eq!(cpu_text(None), "—");
        assert_eq!(cpu_text(Some(0.0)), "0.0%");
        assert_eq!(cpu_text(Some(9.94)), "9.9%");
        assert_eq!(cpu_text(Some(9.96)), "10%");
        assert_eq!(cpu_text(Some(312.4)), "312%");
    }

    #[test]
    fn the_tables_have_a_header_and_one_line_per_row() {
        let table = process_table(&[row(7, "node", 1), row(8, "Browser", 4)]);
        let lines: Vec<&str> = table.lines().collect();
        assert_eq!(lines.len(), 3);
        assert!(lines[0].contains("PID") && lines[0].contains("MEMORY"));
        assert!(
            lines[1].contains("12%") && lines[1].contains("3 MB") && lines[1].ends_with("node")
        );
        assert!(lines[2].ends_with("Browser (4)"));
        assert_eq!(process_table(&[]).lines().count(), 1);
        assert_eq!(port_table(&[]), EMPTY_PORTS);
        let ports = port_table(&[port(Some("/w/shop")), port(None)]);
        assert!(ports.lines().nth(1).unwrap().contains("shop"));
        assert!(ports.lines().nth(2).unwrap().contains(" - "));
        assert_eq!(
            clip("Video Player Pro", 16),
            "Video Player Pro",
            "exactly the width"
        );
        assert_eq!(clip("Video Player Pro X", 16), "Video Player Pr…");
    }

    #[test]
    fn held_rows_keep_their_places_and_gone_ones_stay_marked() {
        let shown = vec![((1, 10), false), ((2, 20), false), ((3, 30), false)];
        let fresh = vec![(3, 31), (4, 40), (1, 11)];
        let held = hold(&shown, fresh.clone(), |row| row.0, true);
        assert_eq!(
            held,
            [((1, 11), false), ((2, 20), true), ((3, 31), false)],
            "4 waits"
        );
        let free = hold(&shown, fresh.clone(), |row| row.0, false);
        assert_eq!(free, [((3, 31), false), ((4, 40), false), ((1, 11), false)]);
        let first = hold(&[], fresh, |row: &(i32, i32)| row.0, true);
        assert_eq!(first.len(), 3, "nothing shown yet: nothing to hold");
    }

    #[test]
    fn a_held_row_takes_the_first_fresh_row_with_its_key() {
        let shown = vec![((1, 10), false)];
        let held = hold(&shown, vec![(1, 11), (1, 12)], |row| row.0, true);
        assert_eq!(held, [((1, 11), false)]);
    }

    #[test]
    fn only_a_row_of_the_same_run_shows_a_stop() {
        let shown = [((11, 5), false), ((12, 6), true)];
        let shows = |stops: &[(i32, i64)]| {
            let stops: Vec<_> = stops
                .iter()
                .map(|&(pid, started_us)| StopFlow::ask(pid, started_us, "node"))
                .collect();
            shows_a_stop(&shown, &stops, |run| *run)
        };
        assert!(!shows(&[]));
        assert!(shows(&[(11, 5)]));
        assert!(shows(&[(12, 6)]), "a gone row still shows it");
        assert!(!shows(&[(13, 5)]), "in the other view");
        assert!(!shows(&[(11, 4)]), "an older run");
        assert!(shows(&[(13, 5), (11, 5)]));
        assert!(!shows_a_stop(
            &[],
            &[StopFlow::ask(11, 5, "node")],
            |run: &(i32, i64)| *run
        ));
    }

    #[test]
    fn a_stop_shows_in_the_row_it_was_asked_in_or_in_one_that_is_left() {
        let shown = |rows: &[(u16, i32, i64, bool)]| -> Vec<(Port, bool)> {
            let rows = rows.iter().map(|&(number, pid, started_us, gone)| {
                let port = Port {
                    port: number,
                    pid,
                    started_us,
                    ..port(None)
                };
                (port, gone)
            });
            rows.collect()
        };
        let run = (11, 5);
        let live = shown(&[
            (80, 11, 4, false),
            (3000, 11, 5, false),
            (8080, 12, 5, false),
            (9229, 11, 5, false),
        ]);
        assert_eq!(stop_row(&live, run, Some(3000)), Some(1));
        assert_eq!(stop_row(&live, run, Some(9229)), Some(3));
        assert_eq!(stop_row(&live, run, None), Some(1), "asked in no port row");
        assert_eq!(stop_row(&live, run, Some(8080)), Some(1), "another's port");
        assert_eq!(stop_row(&live, run, Some(80)), Some(1), "an older run");
        assert_eq!(stop_row(&live[..3], run, Some(9229)), Some(1), "no row");
        assert_eq!(stop_row(&live, (13, 5), Some(3000)), None);
        assert_eq!(stop_row(&[], run, Some(3000)), None);
        let closed = shown(&[(3000, 11, 5, false), (9229, 11, 5, true)]);
        assert_eq!(stop_row(&closed, run, Some(9229)), Some(0), "one is left");
        let first_closed = shown(&[(3000, 11, 5, true), (9229, 11, 5, false)]);
        assert_eq!(stop_row(&first_closed, run, None), Some(1));
        let ended = shown(&[(3000, 11, 5, true), (9229, 11, 5, true)]);
        assert_eq!(stop_row(&ended, run, Some(9229)), Some(1), "it stays");
        assert_eq!(stop_row(&ended, run, None), Some(0));
    }

    #[test]
    fn the_height_counts_one_to_eight_rows() {
        assert_eq!(section_height(0), section_height(1));
        assert!(section_height(2) > section_height(1));
        assert_eq!(
            section_height(VISIBLE_ROWS),
            section_height(VISIBLE_ROWS + 20)
        );
    }

    #[test]
    fn the_view_defaults_to_ports() {
        assert_eq!(View::parse(None), View::Ports);
        assert_eq!(View::parse(Some("nope")), View::Ports);
        assert_eq!(View::parse(Some(View::Processes.name())), View::Processes);
    }
}
