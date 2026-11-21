//! From audio processes to app rows: helpers grouped under their app, names cleaned, sorted.
//! Pure logic.

use std::cmp::Ordering;
use std::sync::Arc;

use toolcrab_platform::{AppId, AppInfo, AudioProcess, Pid};

/// One app in the list. Several audio processes of one app (helpers) make one row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppRow {
    /// Display name, without invisible format characters.
    pub name: String,
    pub app_id: Option<AppId>,
    /// The app's pid, or the process pid when no owning app was found.
    pub pid: Pid,
    /// True when any of its processes has an output stream running (which may be silent).
    pub playing: bool,
    /// Every process of this row that holds an audio connection, sorted.
    pub pids: Vec<Pid>,
    /// True when the row is a regular app (with a Dock icon); false for daemons and helpers
    /// whose owner was not found.
    pub has_owner: bool,
}

impl AppRow {
    /// The text form of `app_id`: what settings, taps and meters are keyed by.
    pub fn key(&self) -> Option<String> {
        self.app_id.as_ref().map(AppId::to_string)
    }
}

/// Finds the owning app of a process (`toolcrab_platform::owning_app` in the app).
pub type OwnerLookup = Arc<dyn Fn(Pid) -> Option<AppInfo> + Send + Sync>;

/// Rows keyed by who they stand for, so helpers of one app land in the same row.
#[derive(PartialEq, Eq)]
enum RowKey {
    App(Pid),
    /// No owning app found: the process stands for itself.
    Process(Pid),
}

/// `name` without leading and trailing invisible format characters (direction marks,
/// zero-width spaces, byte order mark), which some apps put in their names.
pub fn clean_name(name: &str) -> String {
    let invisible = |c: char| matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}');
    name.trim_matches(|c: char| invisible(c) || c.is_whitespace())
        .to_string()
}

/// Groups `processes` into app rows, sorted: playing first, then by name (case-insensitive),
/// then bundle id, then pid. Processes of `self_pid` (Toolcrab) are left out; a process
/// without an owning app keeps a row of its own, named after the process. A process's own
/// `app` is its owner without a lookup; owned rows of one app id are one row.
pub fn group(
    processes: &[AudioProcess],
    owner: &dyn Fn(Pid) -> Option<AppInfo>,
    self_pid: Pid,
) -> Vec<AppRow> {
    let mut rows: Vec<(RowKey, AppRow)> = Vec::new();
    for process in processes {
        if process.pid == self_pid {
            continue;
        }
        let (key, row) = match process.app.clone().or_else(|| owner(process.pid)) {
            Some(app) if app.pid == self_pid => continue,
            Some(app) => (
                RowKey::App(app.pid),
                AppRow {
                    name: clean_name(&app.name),
                    app_id: app.app_id.or_else(|| process.app_id.clone()),
                    pid: app.pid,
                    playing: process.is_playing,
                    pids: vec![process.pid],
                    has_owner: true,
                },
            ),
            None => (
                RowKey::Process(process.pid),
                AppRow {
                    name: clean_name(
                        &process
                            .name
                            .clone()
                            .or_else(|| process.app_id.as_ref().map(AppId::to_string))
                            .unwrap_or_else(|| format!("Process {}", process.pid)),
                    ),
                    app_id: process.app_id.clone(),
                    pid: process.pid,
                    playing: process.is_playing,
                    pids: vec![process.pid],
                    has_owner: false,
                },
            ),
        };
        let same_app = |existing: &AppRow| {
            row.has_owner
                && existing.has_owner
                && row.app_id.is_some()
                && existing.app_id == row.app_id
        };
        match rows
            .iter_mut()
            .find(|(existing_key, existing)| *existing_key == key || same_app(existing))
        {
            Some((_, existing)) => {
                // A pid-less stream stands in with a pid above every real one: the real app wins.
                if row.pid < existing.pid {
                    existing.pid = row.pid;
                    existing.name = row.name;
                }
                existing.playing |= row.playing;
                if !existing.pids.contains(&process.pid) {
                    existing.pids.push(process.pid);
                }
            }
            None => rows.push((key, row)),
        }
    }
    let mut rows: Vec<AppRow> = rows.into_iter().map(|(_, row)| row).collect();
    for row in &mut rows {
        row.pids.sort_unstable();
    }
    rows.sort_by(compare);
    rows
}

fn compare(a: &AppRow, b: &AppRow) -> Ordering {
    b.playing
        .cmp(&a.playing)
        .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        .then_with(|| a.app_id.cmp(&b.app_id))
        .then_with(|| a.pid.cmp(&b.pid))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) const SELF: Pid = Pid(999);

    pub(crate) fn process(pid: u32, bundle: Option<&str>, playing: bool) -> AudioProcess {
        AudioProcess {
            pid: Pid(pid),
            app_id: bundle.map(AppId::bundle),
            name: Some(format!("proc{pid}")),
            is_playing: playing,
            app: None,
        }
    }

    pub(crate) fn app(pid: u32, bundle: &str, name: &str) -> AppInfo {
        AppInfo {
            pid: Pid(pid),
            app_id: Some(AppId::bundle(bundle)),
            name: name.into(),
        }
    }

    /// Browser at 100 with helpers 101–103, Music at 200, Toolcrab itself at SELF.
    pub(crate) fn owners(pid: Pid) -> Option<AppInfo> {
        match pid.0 {
            100..=103 => Some(app(100, "com.example.Browser", "Browser")),
            200 => Some(app(200, "com.apple.Music", "Music")),
            300 => Some(app(300, "org.example.Zeta", "zeta")),
            301 => Some(app(301, "org.example.Alpha", "Alpha")),
            400 => Some(app(400, "com.one.Player", "Player")),
            401 => Some(app(401, "com.two.Player", "Player")),
            500 => Some(app(500, "jp.example.Ongaku", "音楽 Ünïcode")),
            510 => Some(app(510, "net.whatsapp.WhatsApp", "\u{200E}WhatsApp")),
            520 => Some(app(520, "us.zoom.xos", "zoom.us")),
            900 => Some(app(SELF.0, "org.toolcrab.Toolcrab", "Toolcrab")),
            _ => None,
        }
    }

    fn names(rows: &[AppRow]) -> Vec<(&str, bool)> {
        rows.iter()
            .map(|row| (row.name.as_str(), row.playing))
            .collect()
    }

    #[test]
    fn zero_processes_give_zero_rows() {
        assert_eq!(group(&[], &owners, SELF), Vec::new());
    }

    #[test]
    fn helpers_of_one_app_make_one_row_playing_if_any_plays() {
        let processes = [
            process(103, Some("com.example.Browser.helper"), false),
            process(102, Some("com.example.Browser.helper"), true),
            process(101, Some("com.example.Browser.helper"), false),
        ];
        assert_eq!(
            group(&processes, &owners, SELF),
            [AppRow {
                name: "Browser".into(),
                app_id: Some(AppId::bundle("com.example.Browser")),
                pid: Pid(100),
                playing: true,
                pids: vec![Pid(101), Pid(102), Pid(103)],
                has_owner: true,
            }]
        );
    }

    #[test]
    fn nothing_playing_keeps_the_row_not_playing() {
        let processes = [process(101, None, false), process(103, None, false)];
        assert_eq!(
            names(&group(&processes, &owners, SELF)),
            [("Browser", false)]
        );
    }

    #[test]
    fn playing_first_then_name_case_insensitive() {
        let processes = [
            process(300, None, false), // zeta
            process(200, None, true),  // Music
            process(301, None, false), // Alpha
            process(101, None, true),  // Browser
        ];
        assert_eq!(
            names(&group(&processes, &owners, SELF)),
            [
                ("Browser", true),
                ("Music", true),
                ("Alpha", false),
                ("zeta", false)
            ]
        );
    }

    #[test]
    fn same_name_different_bundle_ids_are_two_rows_ordered_by_bundle_id() {
        let processes = [process(401, None, false), process(400, None, false)];
        let rows = group(&processes, &owners, SELF);
        let bundles: Vec<_> = rows.iter().map(AppRow::key).collect();
        assert_eq!(
            bundles,
            [Some("com.one.Player".into()), Some("com.two.Player".into())]
        );
    }

    #[test]
    fn unicode_name_is_kept_and_invisible_marks_are_removed() {
        let rows = group(
            &[process(500, None, true), process(510, None, false)],
            &owners,
            SELF,
        );
        assert_eq!(names(&rows), [("音楽 Ünïcode", true), ("WhatsApp", false)]);
    }

    #[test]
    fn invisible_marks_do_not_change_the_sort_order() {
        // Without cleaning, U+200E would sort WhatsApp after every letter.
        let rows = group(
            &[process(510, None, false), process(300, None, false)],
            &owners,
            SELF,
        );
        assert_eq!(names(&rows), [("WhatsApp", false), ("zeta", false)]);
    }

    #[test]
    fn clean_name_cases() {
        for (raw, clean) in [
            ("\u{200E}WhatsApp", "WhatsApp"),
            ("\u{FEFF}\u{200B}Name\u{200F}", "Name"),
            ("  Spaced  ", "Spaced"),
            ("Mid\u{200E}dle", "Mid\u{200E}dle"),
            ("\u{202A}\u{202C}", ""),
            ("", ""),
            ("Привет", "Привет"),
        ] {
            assert_eq!(clean_name(raw), clean, "{raw:?}");
        }
    }

    #[test]
    fn process_without_owner_gets_its_own_row_named_after_the_process() {
        let mut nameless = process(700, Some("com.example.daemon"), false);
        nameless.name = None;
        let mut anonymous = process(701, None, false);
        anonymous.name = None;
        let rows = group(
            &[process(600, None, true), nameless, anonymous],
            &owners,
            SELF,
        );
        let summary: Vec<(&str, Option<String>, bool)> = rows
            .iter()
            .map(|r| (r.name.as_str(), r.key(), r.has_owner))
            .collect();
        assert_eq!(
            summary,
            [
                ("proc600", None, false),
                (
                    "com.example.daemon",
                    Some("com.example.daemon".into()),
                    false
                ),
                ("Process 701", None, false),
            ]
        );
    }

    #[test]
    fn process_that_vanished_before_the_lookup_still_shows() {
        let rows = group(&[process(650, Some("com.gone.App"), true)], &|_| None, SELF);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].app_id, Some(AppId::bundle("com.gone.App")));
        assert!(!rows[0].has_owner);
    }

    #[test]
    fn two_audio_objects_with_the_same_pid_make_one_row_with_one_pid() {
        let rows = group(
            &[process(600, None, false), process(600, None, true)],
            &owners,
            SELF,
        );
        assert_eq!(names(&rows), [("proc600", true)]);
        assert_eq!(rows[0].pids, [Pid(600)]);
    }

    #[test]
    fn toolcrab_itself_is_left_out() {
        let processes = [
            process(SELF.0, None, true),
            process(900, None, true),
            process(200, None, false),
        ];
        assert_eq!(names(&group(&processes, &owners, SELF)), [("Music", false)]);
    }

    #[test]
    fn app_bundle_id_falls_back_to_the_process_bundle_id() {
        let owner = |_: Pid| {
            Some(AppInfo {
                pid: Pid(42),
                app_id: None,
                name: "App".into(),
            })
        };
        let rows = group(&[process(1, Some("com.process.id"), false)], &owner, SELF);
        assert_eq!(rows[0].app_id, Some(AppId::bundle("com.process.id")));
    }

    #[test]
    fn order_is_stable_across_refreshes_with_play_and_stop() {
        let quiet = [
            process(300, None, false),
            process(200, None, false),
            process(301, None, false),
        ];
        let first = names(&group(&quiet, &owners, SELF))
            .into_iter()
            .map(|(n, _)| n.to_string())
            .collect::<Vec<_>>();
        assert_eq!(first, ["Alpha", "Music", "zeta"]);
        let music_plays = [
            process(300, None, false),
            process(200, None, true),
            process(301, None, false),
        ];
        assert_eq!(
            names(&group(&music_plays, &owners, SELF)),
            [("Music", true), ("Alpha", false), ("zeta", false)]
        );
        let reordered = [
            process(301, None, false),
            process(300, None, false),
            process(200, None, false),
        ];
        let again = names(&group(&reordered, &owners, SELF))
            .into_iter()
            .map(|(n, _)| n.to_string())
            .collect::<Vec<_>>();
        assert_eq!(again, first);
    }

    const STAND_IN: u32 = 1 << 31 | 7;

    /// A process standing for the app `bundle` (a stream without a pid).
    fn named(pid: u32, bundle: &str, name: &str, playing: bool) -> AudioProcess {
        AudioProcess {
            app: Some(app(pid, bundle, name)),
            ..process(pid, Some(bundle), playing)
        }
    }

    #[test]
    fn a_process_naming_its_app_is_a_listed_row_without_an_owner_lookup() {
        let never = |pid: Pid| -> Option<AppInfo> { panic!("asked for {pid}") };
        let rows = group(
            &[named(
                STAND_IN,
                "com.example.Player",
                "\u{200E}Player",
                true,
            )],
            &never,
            SELF,
        );
        assert_eq!(
            rows,
            [AppRow {
                name: "Player".into(),
                app_id: Some(AppId::bundle("com.example.Player")),
                pid: Pid(STAND_IN),
                playing: true,
                pids: vec![Pid(STAND_IN)],
                has_owner: true,
            }]
        );
    }

    #[test]
    fn a_process_naming_an_app_that_runs_joins_its_row_in_either_order() {
        let stand_in = named(STAND_IN, "com.apple.Music", "Music (stream)", true);
        for processes in [
            [process(200, None, false), stand_in.clone()],
            [stand_in.clone(), process(200, None, false)],
        ] {
            let rows = group(&processes, &owners, SELF);
            assert_eq!(rows.len(), 1, "{processes:?}");
            assert_eq!(rows[0].name, "Music", "the running app names the row");
            assert_eq!(rows[0].pid, Pid(200), "the real pid, not the stand-in");
            assert_eq!(rows[0].pids, [Pid(200), Pid(STAND_IN)]);
            assert!(rows[0].playing);
        }
    }

    #[test]
    fn a_process_naming_another_app_or_none_keeps_its_own_row() {
        let rows = group(
            &[
                process(200, None, false),
                named(STAND_IN, "org.example.Other", "Other", false),
                named(STAND_IN + 1, "org.example.Other", "Other", true),
                process(777, Some("com.apple.Music"), false),
            ],
            &owners,
            SELF,
        );
        let listed: Vec<(&str, Vec<Pid>, bool)> = rows
            .iter()
            .map(|row| (row.name.as_str(), row.pids.clone(), row.has_owner))
            .collect();
        assert_eq!(
            listed,
            [
                ("Other", vec![Pid(STAND_IN), Pid(STAND_IN + 1)], true),
                ("Music", vec![Pid(200)], true),
                ("proc777", vec![Pid(777)], false),
            ],
            "an unowned helper with the same id is not merged into the app"
        );
    }
}
