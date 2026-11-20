//! The lists the section and the commands show: processes with their CPU share, listening
//! ports merged over IPv4 and IPv6, filters, the top N and app grouping. Pure.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use serde::Serialize;
use toolcrab_platform::ListeningPort;

/// One process of the current user, as the section shows it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Process {
    pub pid: i32,
    pub ppid: i32,
    pub name: String,
    pub path: Option<String>,
    /// With the pid it names one run of a process (pids are reused).
    pub started_us: i64,
    /// Percent of one core since the previous sample (over 100 on several cores); `None` for
    /// the first sample of a process.
    pub cpu_percent: Option<f64>,
    /// Resident memory in bytes.
    pub resident: u64,
}

/// A port some process of the current user listens on (TCP).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Port {
    pub port: u16,
    /// `*`, or the addresses (IPv4 before IPv6), without repeats.
    pub addresses: Vec<String>,
    pub pid: i32,
    pub name: String,
    pub started_us: i64,
    /// The process's working directory.
    pub cwd: Option<String>,
}

impl Port {
    /// The last component of the working directory: what tells two `node` servers apart.
    pub fn folder(&self) -> Option<&str> {
        folder_of(self.cwd.as_deref()?)
    }
}

/// The last path component; `None` for `/` or an empty path.
pub fn folder_of(path: &str) -> Option<&str> {
    path.trim_end_matches('/')
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
}

/// The CPU share between two readings of one process's CPU time `elapsed` apart: `None` without
/// a previous reading, with no time between them, or when the counter went backwards.
pub fn cpu_percent(before_ns: Option<u64>, now_ns: Option<u64>, elapsed: Duration) -> Option<f64> {
    let (before, now) = (before_ns?, now_ns?);
    let elapsed = elapsed.as_nanos();
    if now < before || elapsed == 0 {
        return None;
    }
    Some((now - before) as f64 * 100.0 / elapsed as f64)
}

/// The sockets merged into one entry per port and process, sorted by port, then pid.
pub fn merge_ports(sockets: &[ListeningPort]) -> Vec<(u16, i32, Vec<String>)> {
    let mut merged: BTreeMap<(u16, i32), Vec<String>> = BTreeMap::new();
    for socket in sockets {
        let Ok(pid) = i32::try_from(socket.pid) else {
            continue;
        };
        let addresses = merged.entry((socket.port, pid)).or_default();
        if !addresses.contains(&socket.address) {
            addresses.push(socket.address.clone());
        }
    }
    merged
        .into_iter()
        .map(|((port, pid), mut addresses)| {
            if addresses.iter().any(|address| address == "*") {
                addresses = vec!["*".into()];
            } else {
                // IPv4 (no `:`) first.
                addresses.sort_by_key(|address| address.contains(':'));
            }
            (port, pid, addresses)
        })
        .collect()
}

/// A typed filter: digits match a port or pid by prefix, anything else a name, case-blind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Filter {
    All,
    Number(String),
    Text(String),
}

impl Filter {
    pub fn parse(text: &str) -> Self {
        let text = text.trim();
        if text.is_empty() {
            Filter::All
        } else if text.chars().all(|c| c.is_ascii_digit()) {
            Filter::Number(text.into())
        } else {
            Filter::Text(text.to_lowercase())
        }
    }

    /// Whether a row with this number (port or pid) and these names passes.
    pub fn matches(&self, number: i64, names: &[&str]) -> bool {
        match self {
            Filter::All => true,
            Filter::Number(prefix) => number.to_string().starts_with(prefix.as_str()),
            Filter::Text(text) => names
                .iter()
                .any(|name| name.to_lowercase().contains(text.as_str())),
        }
    }
}

pub fn filter_ports<'a>(ports: &'a [Port], filter: &Filter) -> Vec<&'a Port> {
    ports
        .iter()
        .filter(|port| {
            filter.matches(
                i64::from(port.port),
                &[port.name.as_str(), port.folder().unwrap_or("")],
            )
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Sort {
    #[default]
    Cpu,
    Memory,
}

impl Sort {
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "cpu" => Some(Sort::Cpu),
            "memory" => Some(Sort::Memory),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Sort::Cpu => "cpu",
            Sort::Memory => "memory",
        }
    }
}

/// A line of the process list: one process, or an app with its helpers (summed).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Row {
    /// The process a Stop ends: the process, or the app's main process.
    pub pid: i32,
    pub started_us: i64,
    pub name: String,
    pub cpu_percent: Option<f64>,
    pub resident: u64,
    /// Processes in the row (1 without helpers).
    pub count: usize,
    pub path: Option<String>,
}

/// The outermost `.app` bundle a path lies in (`/Applications/X.app`).
pub fn bundle_of(path: &str) -> Option<&str> {
    let end = path.find(".app/")? + ".app".len();
    Some(&path[..end])
}

/// Whether `path` is the bundle's own executable (`<bundle>/Contents/MacOS/<name>`).
fn is_main(path: &str, bundle: &str) -> bool {
    path.strip_prefix(bundle)
        .and_then(|rest| rest.strip_prefix("/Contents/MacOS/"))
        .is_some_and(|name| !name.is_empty() && !name.contains('/'))
}

/// The rows of `processes`. With `grouped`, the processes inside one app bundle become one
/// row named after the bundle, led by its main process: the one bundle executable not started
/// by another member, else the one member not started by another. Without a single leader
/// they stay separate. Order: as given.
pub fn rows(processes: &[Process], grouped: bool) -> Vec<Row> {
    let single = |process: &Process| Row {
        pid: process.pid,
        started_us: process.started_us,
        name: process.name.clone(),
        cpu_percent: process.cpu_percent,
        resident: process.resident,
        count: 1,
        path: process.path.clone(),
    };
    if !grouped {
        return processes.iter().map(single).collect();
    }
    let mut members: HashMap<&str, Vec<&Process>> = HashMap::new();
    for process in processes {
        if let Some(bundle) = process.path.as_deref().and_then(bundle_of) {
            members.entry(bundle).or_default().push(process);
        }
    }
    let leader_of = |bundle: &str| -> Option<i32> {
        let group = members.get(bundle)?;
        if group.len() < 2 {
            return None;
        }
        let roots: Vec<&&Process> = group
            .iter()
            .filter(|process| !group.iter().any(|other| other.pid == process.ppid))
            .collect();
        let main: Vec<&&&Process> = roots
            .iter()
            .filter(|process| {
                process
                    .path
                    .as_deref()
                    .is_some_and(|path| is_main(path, bundle))
            })
            .collect();
        match (main.as_slice(), roots.as_slice()) {
            ([main], _) => Some(main.pid),
            (_, [root]) => Some(root.pid),
            _ => None,
        }
    };
    let mut done: Vec<&str> = Vec::new();
    let mut result = Vec::new();
    for process in processes {
        let bundle = process.path.as_deref().and_then(bundle_of);
        let Some((bundle, leader)) = bundle.and_then(|bundle| Some((bundle, leader_of(bundle)?)))
        else {
            result.push(single(process));
            continue;
        };
        if done.contains(&bundle) {
            continue;
        }
        done.push(bundle);
        let group = &members[bundle];
        let main = group
            .iter()
            .find(|member| member.pid == leader)
            .expect("a member");
        let cpu: Vec<f64> = group
            .iter()
            .filter_map(|member| member.cpu_percent)
            .collect();
        result.push(Row {
            pid: main.pid,
            started_us: main.started_us,
            name: folder_of(bundle)
                .map(|name| name.trim_end_matches(".app").to_string())
                .unwrap_or_else(|| main.name.clone()),
            cpu_percent: (!cpu.is_empty()).then(|| cpu.iter().sum()),
            resident: group.iter().map(|member| member.resident).sum(),
            count: group.len(),
            path: main.path.clone(),
        });
    }
    result
}

/// The `limit` rows that pass `filter`, highest `sort` value first; ties by name, then pid.
pub fn top(rows: Vec<Row>, sort: Sort, filter: &Filter, limit: usize) -> Vec<Row> {
    let mut rows: Vec<Row> = rows
        .into_iter()
        .filter(|row| filter.matches(i64::from(row.pid), &[row.name.as_str()]))
        .collect();
    let value = |row: &Row| match sort {
        Sort::Cpu => row.cpu_percent.unwrap_or(0.0),
        Sort::Memory => row.resident as f64,
    };
    rows.sort_by(|a, b| {
        value(b)
            .total_cmp(&value(a))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then(a.pid.cmp(&b.pid))
    });
    rows.truncate(limit);
    rows
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use toolcrab_platform::Pid;

    fn socket(port: u16, address: &str, pid: u32) -> ListeningPort {
        ListeningPort {
            port,
            address: address.into(),
            pid: Pid(pid),
        }
    }

    pub(crate) fn process(pid: i32, name: &str, cpu: Option<f64>, resident: u64) -> Process {
        Process {
            pid,
            ppid: 1,
            name: name.into(),
            path: Some(format!("/usr/local/bin/{name}")),
            started_us: i64::from(pid) * 10,
            cpu_percent: cpu,
            resident,
        }
    }

    fn port(port: u16, name: &str, cwd: Option<&str>) -> Port {
        Port {
            port,
            addresses: vec!["*".into()],
            pid: i32::from(port),
            name: name.into(),
            started_us: 0,
            cwd: cwd.map(str::to_string),
        }
    }

    #[test]
    fn ipv4_and_ipv6_sockets_of_one_process_merge_and_repeats_go() {
        let merged = merge_ports(&[
            socket(3000, "::1", 7),
            socket(3000, "127.0.0.1", 7),
            socket(3000, "127.0.0.1", 7),
            socket(80, "*", 9),
            socket(80, "*", 9),
        ]);
        assert_eq!(
            merged,
            [
                (80, 9, vec!["*".to_string()]),
                (3000, 7, vec!["127.0.0.1".to_string(), "::1".to_string()]),
            ]
        );
    }

    #[test]
    fn any_address_wins_over_a_specific_one_of_the_same_process() {
        let merged = merge_ports(&[socket(5000, "127.0.0.1", 3), socket(5000, "*", 3)]);
        assert_eq!(merged, [(5000, 3, vec!["*".to_string()])]);
    }

    #[test]
    fn two_processes_on_one_port_stay_two_entries_in_pid_order() {
        let merged = merge_ports(&[socket(8080, "*", 20), socket(8080, "::1", 10)]);
        assert_eq!(
            merged
                .iter()
                .map(|(port, pid, _)| (*port, *pid))
                .collect::<Vec<_>>(),
            [(8080, 10), (8080, 20)]
        );
    }

    #[test]
    fn the_lowest_and_highest_ports_sort_at_the_ends() {
        let merged = merge_ports(&[
            socket(65535, "*", 1),
            socket(0, "*", 2),
            socket(443, "*", 3),
        ]);
        assert_eq!(
            merged.iter().map(|entry| entry.0).collect::<Vec<_>>(),
            [0, 443, 65535]
        );
        assert!(merge_ports(&[]).is_empty());
    }

    #[test]
    fn a_number_filter_matches_ports_by_prefix_only() {
        let ports = [
            port(3000, "node", Some("/w/shop")),
            port(30001, "node", None),
            port(8300, "ruby", None),
            port(0, "zero", None),
            port(65535, "max", None),
        ];
        let shown = |text: &str| -> Vec<u16> {
            filter_ports(&ports, &Filter::parse(text))
                .iter()
                .map(|port| port.port)
                .collect()
        };
        assert_eq!(
            shown("30"),
            [3000, 30001],
            "8300 contains 30 but does not start with it"
        );
        assert_eq!(shown("3000"), [3000, 30001]);
        assert_eq!(shown("30000"), Vec::<u16>::new());
        assert_eq!(shown("0"), [0]);
        assert_eq!(shown("65535"), [65535]);
        assert_eq!(shown(" "), [3000, 30001, 8300, 0, 65535], "blank shows all");
    }

    #[test]
    fn a_text_filter_matches_the_name_or_the_folder_case_blind() {
        let ports = [
            port(3000, "node", Some("/w/Shop-Front/")),
            port(4000, "Ruby", None),
        ];
        let shown = |text: &str| -> Vec<u16> {
            filter_ports(&ports, &Filter::parse(text))
                .iter()
                .map(|port| port.port)
                .collect()
        };
        assert_eq!(shown("shop"), [3000], "the folder");
        assert_eq!(shown("RUBY"), [4000]);
        assert_eq!(shown("o"), [3000], "node; Ruby has no o");
        assert_eq!(
            shown("3000x"),
            Vec::<u16>::new(),
            "digits and letters: a name"
        );
    }

    #[test]
    fn the_folder_is_the_last_component() {
        assert_eq!(folder_of("/Users/x/work/shop"), Some("shop"));
        assert_eq!(folder_of("/Users/x/work/shop/"), Some("shop"));
        assert_eq!(folder_of("/"), None);
        assert_eq!(folder_of(""), None);
        assert_eq!(port(1, "a", None).folder(), None);
    }

    #[test]
    fn cpu_needs_two_readings_time_between_and_a_counter_that_grew() {
        let second = Duration::from_secs(1);
        assert_eq!(cpu_percent(None, Some(5), second), None, "first sample");
        assert_eq!(cpu_percent(Some(5), None, second), None, "unreadable now");
        assert_eq!(
            cpu_percent(Some(10), Some(9), second),
            None,
            "went backwards"
        );
        assert_eq!(cpu_percent(Some(10), Some(20), Duration::ZERO), None);
        assert_eq!(cpu_percent(Some(10), Some(10), second), Some(0.0), "idle");
        assert_eq!(cpu_percent(Some(0), Some(500_000_000), second), Some(50.0));
        assert_eq!(
            cpu_percent(Some(0), Some(3_000_000_000), second),
            Some(300.0),
            "three cores busy"
        );
    }

    #[test]
    fn top_sorts_by_the_value_and_breaks_ties_by_name_then_pid() {
        let rows = rows(
            &[
                process(5, "beta", Some(10.0), 1),
                process(3, "alpha", Some(10.0), 9),
                process(4, "Alpha", Some(10.0), 2),
                process(9, "idle", None, 5),
                process(2, "busy", Some(80.0), 3),
            ],
            false,
        );
        let pids = |sort: Sort, limit: usize| -> Vec<i32> {
            top(rows.clone(), sort, &Filter::All, limit)
                .iter()
                .map(|row| row.pid)
                .collect()
        };
        assert_eq!(
            pids(Sort::Cpu, 15),
            [2, 3, 4, 5, 9],
            "no CPU value counts as 0"
        );
        assert_eq!(pids(Sort::Memory, 15), [3, 9, 2, 4, 5]);
        assert_eq!(pids(Sort::Cpu, 2), [2, 3], "the limit cuts inside a tie");
        assert_eq!(pids(Sort::Cpu, 0), Vec::<i32>::new());
        let named: Vec<i32> = top(rows.clone(), Sort::Cpu, &Filter::parse("alp"), 15)
            .iter()
            .map(|row| row.pid)
            .collect();
        assert_eq!(named, [3, 4]);
        let by_pid: Vec<i32> = top(rows, Sort::Cpu, &Filter::parse("9"), 15)
            .iter()
            .map(|row| row.pid)
            .collect();
        assert_eq!(by_pid, [9]);
    }

    fn in_app(pid: i32, ppid: i32, path: &str, cpu: Option<f64>, resident: u64) -> Process {
        Process {
            ppid,
            path: Some(path.into()),
            ..process(pid, path.rsplit('/').next().unwrap(), cpu, resident)
        }
    }

    #[test]
    fn helpers_inside_an_app_bundle_sum_into_the_app_row() {
        let app = "/Applications/Web Browser.app";
        let processes = [
            in_app(
                100,
                1,
                &format!("{app}/Contents/MacOS/Web Browser"),
                Some(5.0),
                100,
            ),
            in_app(
                101,
                100,
                &format!(
                    "{app}/Contents/Frameworks/H.framework/Helpers/Web Helper.app/Contents/MacOS/Web Helper"
                ),
                Some(20.0),
                50,
            ),
            in_app(
                102,
                100,
                &format!("{app}/Contents/MacOS/Web Helper"),
                None,
                25,
            ),
            process(7, "node", Some(1.0), 10),
        ];
        let grouped = rows(&processes, true);
        assert_eq!(grouped.len(), 2);
        assert_eq!(
            (grouped[0].pid, grouped[0].name.as_str(), grouped[0].count),
            (100, "Web Browser", 3)
        );
        assert_eq!(
            grouped[0].cpu_percent,
            Some(25.0),
            "the unknown helper adds nothing"
        );
        assert_eq!(grouped[0].resident, 175);
        assert_eq!((grouped[1].pid, grouped[1].count), (7, 1));
        assert_eq!(rows(&processes, false).len(), 4, "flat");
    }

    #[test]
    fn two_instances_of_one_app_or_a_lone_process_stay_separate() {
        let path = "/Applications/Editor.app/Contents/MacOS/Editor";
        let two = [in_app(1, 50, path, None, 1), in_app(2, 60, path, None, 1)];
        assert_eq!(rows(&two, true).len(), 2, "two main processes: not grouped");
        let lone = [in_app(1, 50, path, Some(1.0), 1)];
        let row = &rows(&lone, true)[0];
        assert_eq!(
            (row.name.as_str(), row.count),
            ("Editor", 1),
            "the process name"
        );
        let service = "/Applications/Editor.app/Contents/XPCServices/S.xpc/Contents/MacOS/S";
        let launched = [in_app(1, 50, path, None, 1), in_app(3, 1, service, None, 1)];
        let launched = rows(&launched, true);
        assert_eq!(
            (launched.len(), launched[0].pid),
            (1, 1),
            "a service launchd started joins"
        );
        let two_services = [
            in_app(3, 1, service, None, 1),
            in_app(4, 1, service, None, 1),
        ];
        assert_eq!(
            rows(&two_services, true).len(),
            2,
            "no main process, two roots"
        );
        let no_cpu = [in_app(1, 50, path, None, 1), in_app(2, 1, path, None, 1)];
        let no_cpu = rows(&no_cpu, true);
        assert_eq!(
            (no_cpu.len(), no_cpu[0].count),
            (1, 2),
            "2 was started by 1"
        );
        assert_eq!(no_cpu[0].cpu_percent, None, "no member has a value yet");
    }

    #[test]
    fn the_bundle_is_the_outermost_app() {
        assert_eq!(
            bundle_of("/Applications/A.app/Contents/B.app/Contents/MacOS/B"),
            Some("/Applications/A.app")
        );
        assert_eq!(bundle_of("/usr/bin/node"), None);
        assert_eq!(
            bundle_of("/Applications/A.app"),
            None,
            "the bundle itself is no member"
        );
    }
}
