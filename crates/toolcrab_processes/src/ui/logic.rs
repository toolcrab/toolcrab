//! What the section and the CLI show, as plain data: the row texts, the tables, and rows that
//! hold their place while the pointer is over the list. Pure.

use toolcrab_monitor::service::snapshot::format_bytes;

use crate::service::list::{Port, Row};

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
pub const EMPTY_PORTS: &str = "None of your processes listens on a TCP port.";
pub const EMPTY_PROCESSES: &str = "No process matches.";
pub const WAITING_TEXT: &str = "Reading processes…";
pub const PORT_PLACEHOLDER: &str = "Filter: port or name";
pub const PROCESS_PLACEHOLDER: &str = "Filter: name or pid";

/// The section's height for `rows` rows (at least one, at most `VISIBLE_ROWS`; more scroll).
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
    let mut text = format!(
        "{} on {} (pid {})",
        port.name,
        port.addresses.join(", "),
        port.pid
    );
    if let Some(cwd) = &port.cwd {
        text.push_str(&format!("\n{cwd}"));
    }
    text
}

/// The process row's title: the name, with the helper count of an app.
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

/// The rows to draw. While `held` (the pointer is over the list or a confirm is open) the
/// shown rows keep their places: each takes its fresh values, a row that is gone stays (marked
/// `true`), and new rows wait. Otherwise the fresh rows, as they come.
pub fn hold<T: Clone, K: PartialEq>(
    shown: &[(T, bool)],
    fresh: Vec<T>,
    key: impl Fn(&T) -> K,
    held: bool,
) -> Vec<(T, bool)> {
    if !held || shown.is_empty() {
        return fresh.into_iter().map(|row| (row, false)).collect();
    }
    shown
        .iter()
        .map(|(old, _)| {
            let wanted = key(old);
            match fresh.iter().find(|row| key(row) == wanted) {
                Some(row) => (row.clone(), false),
                None => (old.clone(), true),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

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
            port_title(&port(Some("/"))),
            "3000 · node",
            "the root has no folder name"
        );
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
