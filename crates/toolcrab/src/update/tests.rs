use super::*;
use toolcrab_core::Caller;
use toolcrab_core::setting::{self, Protection};
use toolcrab_update::service::Offer;

fn version(text: &str) -> Version {
    Version::parse(text).unwrap()
}

fn status(state: State) -> Status {
    let offer = state_version(&state)
        .filter(|_| {
            !matches!(
                state,
                State::Pending { .. } | State::Updated { .. } | State::InstallFailed { .. }
            )
        })
        .map(|version| {
            Arc::new(Offer {
                version: version.clone(),
                notes: Vec::new(),
                page_url: "https://github.com/toolcrab/toolcrab/releases/tag/v0.2.0".into(),
            })
        });
    Status {
        state,
        offer,
        page_only: None,
        snoozed: false,
        last_check: None,
        error: None,
        notice: None,
    }
}

fn v2() -> Version {
    version("0.2.0")
}

fn every_state() -> Vec<State> {
    vec![
        State::Idle,
        State::Checking { asked: true },
        State::UpToDate,
        State::Available { version: v2() },
        State::CheckFailed,
        State::Downloading {
            version: v2(),
            done: 10,
            total: 100,
        },
        State::Ready { version: v2() },
        State::DownloadFailed { version: v2() },
        State::Installing { version: v2() },
        State::Pending { version: v2() },
        State::Updated { version: v2() },
        State::InstallFailed { version: v2() },
    ]
}

const REQUESTS: [Request; 6] = [
    Request::CheckNow,
    Request::Install,
    Request::Cancel,
    Request::Later,
    Request::Skip,
    Request::Restart,
];

fn fitting(state: State) -> Vec<Request> {
    let status = status(state);
    REQUESTS
        .into_iter()
        .filter(|request| fits(*request, &status, true).is_ok())
        .collect()
}

#[test]
fn each_request_fits_only_the_states_the_machine_takes_it_in() {
    use Request::*;
    let expected: [&[Request]; 12] = [
        &[CheckNow],                       // idle
        &[CheckNow],                       // checking: the machine ignores a second one
        &[CheckNow],                       // up to date
        &[CheckNow, Install, Later, Skip], // available
        &[CheckNow],                       // check failed
        &[Cancel],                         // downloading
        &[Later, Restart],                 // ready
        &[CheckNow, Install, Later, Skip], // download failed: Install tries again
        &[],                               // installing
        &[],                               // pending
        &[CheckNow],                       // updated
        &[CheckNow],                       // install failed
    ];
    for (state, expected) in every_state().into_iter().zip(expected) {
        let name = state_name(&state);
        assert_eq!(fitting(state), expected, "{name}");
    }
}

#[test]
fn a_request_that_does_not_fit_says_why_and_what_to_do() {
    let error = |request, state| fits(request, &status(state), true).unwrap_err();
    assert_eq!(
        error(Request::Install, State::Idle),
        "no update is offered; check first (update.check)"
    );
    assert_eq!(
        error(Request::Install, State::Ready { version: v2() }),
        "the update is downloaded; restart to install it (update.restart)"
    );
    assert_eq!(
        error(Request::Skip, State::Ready { version: v2() }),
        "the update is downloaded; restart to install it (update.restart)"
    );
    assert_eq!(
        error(Request::Cancel, State::UpToDate),
        "no download is running"
    );
    assert_eq!(
        error(Request::Restart, State::Available { version: v2() }),
        "no update is downloaded and ready"
    );
    let downloading = State::Downloading {
        version: v2(),
        done: 0,
        total: 0,
    };
    assert_eq!(
        error(Request::CheckNow, downloading.clone()),
        "cannot check now: the update is downloading"
    );
    assert_eq!(
        error(Request::Install, downloading),
        "the update is downloading"
    );
}

#[test]
fn a_page_only_update_is_never_installed_and_names_its_page() {
    for reason in [
        PageReason::Manual,
        PageReason::NoAsset,
        PageReason::NoSums,
        PageReason::NotWritable,
        PageReason::AppLocation,
    ] {
        let mut offered = status(State::Available { version: v2() });
        offered.page_only = Some(reason);
        let error = fits(Request::Install, &offered, true).unwrap_err();
        assert!(
            error.contains(&page_reason(reason).replace('_', " ")),
            "{error}"
        );
        assert!(error.ends_with("releases/tag/v0.2.0"), "{error}");
        for request in [Request::CheckNow, Request::Later, Request::Skip] {
            assert_eq!(fits(request, &offered, true), Ok(()), "{request:?}");
        }
    }
}

#[test]
fn an_unmanaged_copy_takes_no_request_at_all() {
    for state in every_state() {
        let status = status(state);
        for request in REQUESTS {
            let error = fits(request, &status, false).unwrap_err();
            assert!(error.contains("development or source build"), "{error}");
        }
    }
    let error = asked(Request::CheckNow, Some(&status(State::Idle)), false).unwrap_err();
    assert_eq!(error.code, ErrorCode::Failed);
    assert_eq!(
        status_json(&status(State::Idle), false, None)["managed"],
        json!(false)
    );
}

#[test]
fn each_command_asks_for_its_own_request_and_status_for_none() {
    let cases = [
        (CHECK, Some(Request::CheckNow)),
        (INSTALL, Some(Request::Install)),
        (SKIP, Some(Request::Skip)),
        (LATER, Some(Request::Later)),
        (RESTART, Some(Request::Restart)),
        (CANCEL, Some(Request::Cancel)),
        (STATUS, None),
        ("update.nothing", None),
    ];
    for (name, request) in cases {
        assert_eq!(request_of(name), request, "{name}");
    }
    assert_eq!(requested(INSTALL)["requested"], json!(INSTALL));
}

#[test]
fn a_misfit_request_fails_and_without_a_worker_every_request_is_unavailable() {
    let available = status(State::Available { version: v2() });
    for request in [Request::Cancel, Request::Restart] {
        let error = asked(request, Some(&available), true).unwrap_err();
        assert_eq!(error.code, ErrorCode::Failed, "{request:?}");
    }
    assert!(asked(Request::Install, Some(&available), true).is_ok());
    for request in REQUESTS {
        let error = asked(request, None, true).unwrap_err();
        assert_eq!(error.code, ErrorCode::Unavailable, "{request:?}");
    }
}

#[test]
fn the_status_answer_has_stable_fields_and_no_text_for_people() {
    let mut downloading = status(State::Downloading {
        version: v2(),
        done: 512,
        total: 2048,
    });
    downloading.snoozed = true;
    downloading.last_check = Some(1_700_000_000);
    downloading.error = Some(Failure::Server(503));
    let shown = status_json(&downloading, true, None);
    assert_eq!(
        shown,
        json!({
            "running": env!("CARGO_PKG_VERSION"),
            "managed": true,
            "state": "downloading",
            "version": "0.2.0",
            "offered": "0.2.0",
            "page_url": "https://github.com/toolcrab/toolcrab/releases/tag/v0.2.0",
            "page_only": null,
            "snoozed": true,
            "last_check": 1_700_000_000u64,
            "error": { "code": "server", "status": 503 },
            "stranded": false,
            "progress": { "done": 512, "total": 2048 },
        })
    );
    let mut idle = status(State::Idle);
    idle.page_only = Some(PageReason::Manual);
    idle.error = Some(Failure::RateLimited { until: 42 });
    let shown = status_json(&idle, false, None);
    assert_eq!(shown["state"], json!("idle"));
    assert_eq!(shown["version"], Value::Null);
    assert_eq!(shown["offered"], Value::Null);
    assert_eq!(shown["page_only"], json!("manual"));
    assert_eq!(shown["progress"], Value::Null);
    assert_eq!(
        shown["error"],
        json!({ "code": "rate_limited", "until": 42 })
    );
    let updated = status_json(&status(State::Updated { version: v2() }), true, None);
    assert_eq!(
        (&updated["state"], &updated["version"]),
        (&json!("updated"), &json!("0.2.0"))
    );
    assert_eq!(updated["offered"], Value::Null);
}

#[test]
fn every_state_and_failure_has_its_own_word() {
    let names: Vec<&str> = every_state().iter().map(state_name).collect();
    let unique: std::collections::BTreeSet<&str> = names.iter().copied().collect();
    assert_eq!(unique.len(), names.len(), "{names:?}");
    let failures = [
        Failure::Offline,
        Failure::RateLimited { until: 1 },
        Failure::Server(500),
        Failure::BadList,
        Failure::BadSums,
        Failure::NotInSums,
        Failure::Damaged,
        Failure::Disk,
        Failure::FileChanged,
        Failure::StartFailed,
        Failure::Unverified,
        Failure::NotReplaced,
        Failure::Stranded,
    ];
    let codes: std::collections::BTreeSet<String> = failures
        .into_iter()
        .map(|failure| failure_json(failure)["code"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(codes.len(), failures.len());
    assert!(
        codes
            .iter()
            .all(|code| code.chars().all(|c| c.is_ascii_lowercase() || c == '_'))
    );
}

/// A home with `Downloads/Toolcrab.app` and the two Applications folders to look in.
struct Folders {
    temp: toolcrab_core::testing::TempDir,
    applications: [PathBuf; 2],
}

impl Folders {
    fn new(name: &str) -> Self {
        let temp = toolcrab_core::testing::TempDir::new(name);
        let applications = ["system", "user"].map(|dir| temp.path().join(dir));
        std::fs::create_dir_all(temp.path().join("Downloads/Toolcrab.app")).unwrap();
        Self { temp, applications }
    }

    fn found(&self, bundle: PathBuf, in_place: bool) -> Option<Stranded> {
        let install = Install::MacApp(MacApp { bundle, in_place });
        stranded_of(&install, &self.applications)
    }

    /// What a copy that runs from Downloads finds, replaceable there or not.
    fn seen_in_downloads(&self) -> Option<Stranded> {
        let copy = self.temp.path().join("Downloads/Toolcrab.app");
        let found = self.found(copy.clone(), true);
        assert_eq!(self.found(copy, false), found);
        found
    }
}

#[test]
fn the_app_this_copy_was_started_from_is_found_stranded_beside_its_place() {
    let folders = Folders::new("update-stranded-own");
    let place = folders.temp.path().join("Apps/Toolcrab Beta.app");
    let hidden = bundle::hidden(&place);
    std::fs::create_dir_all(&place).unwrap();
    assert_eq!(folders.found(place.clone(), true), None);
    std::fs::rename(&place, &hidden).unwrap();
    let own = Some(Stranded { hidden, own: true });
    assert_eq!(folders.found(place.clone(), true), own);
    assert_eq!(folders.found(place.clone(), false), None, "never swapped");
    assert_eq!(
        stranded_of(&Install::AppImage(place.clone()), &folders.applications),
        None
    );
    std::fs::create_dir(&place).unwrap();
    assert_eq!(folders.found(place, true), None, "an update filled it");
}

#[test]
fn an_app_stranded_in_an_applications_folder_is_found_from_a_copy_elsewhere() {
    for index in [0, 1] {
        for name in [".toolcrab-old-Toolcrab", bundle::SHARED_HIDDEN_NAME] {
            let folders = Folders::new(&format!("update-stranded-{index}{name}"));
            assert_eq!(folders.seen_in_downloads(), None, "no Applications folder");
            for folder in &folders.applications {
                std::fs::create_dir_all(folder.join("Toolcrab.app")).unwrap();
            }
            assert_eq!(folders.seen_in_downloads(), None, "both at their place");
            let place = folders.applications[index].join("Toolcrab.app");
            let hidden = place.with_file_name(name);
            std::fs::remove_dir(&place).unwrap();
            std::fs::write(&hidden, "").unwrap();
            assert_eq!(folders.seen_in_downloads(), None, "a file is no app");
            std::fs::remove_file(&hidden).unwrap();
            std::fs::create_dir(&hidden).unwrap();
            let found = Some(Stranded { hidden, own: false });
            assert_eq!(folders.seen_in_downloads(), found);
            let other = folders.applications[1 - index].join("Toolcrab.app");
            assert_eq!(folders.found(other, true), found, "from the other folder");
            assert_eq!(
                stranded_of(&Install::Unmanaged, &folders.applications),
                None,
                "a development copy"
            );
        }
    }
}

#[gpui::test]
fn update_status_tells_a_stranded_app_until_it_is_repaired(cx: &mut gpui::TestAppContext) {
    let temp = toolcrab_core::testing::TempDir::new("update-status-stranded");
    let bundle = temp.path().join("Toolcrab.app");
    let old = bundle::hidden(&bundle);
    let install = Install::MacApp(MacApp {
        bundle: bundle.clone(),
        in_place: true,
    });
    let shown = |state: State, error: Option<Failure>| {
        cx.update(|cx| {
            cx.set_global(Update {
                worker: None,
                status: Some(Status {
                    error,
                    ..status(state)
                }),
                managed: true,
                restart_asked: false,
                seen_notice: 0,
            });
            let command = Command::new(STATUS, json!({}));
            let answer = run_with(&command, || stranded_of(&install, &[]), cx).unwrap();
            (answer["stranded"].clone(), answer["error"].clone())
        })
    };
    let failed = || State::InstallFailed { version: v2() };
    let stranded = json!({ "code": "stranded" });

    std::fs::create_dir(&bundle).unwrap();
    assert_eq!(shown(State::Idle, None), (json!(false), Value::Null));

    std::fs::rename(&bundle, &old).unwrap();
    assert_eq!(
        shown(failed(), Some(Failure::Stranded)),
        (json!(true), stranded)
    );
    assert_eq!(
        shown(State::UpToDate, None),
        (json!(true), Value::Null),
        "a later check cleared the error, not the fact"
    );
    assert_eq!(
        shown(State::CheckFailed, Some(Failure::Offline)),
        (json!(true), json!({ "code": "offline" })),
        "a later error does not hide it"
    );

    std::fs::rename(&old, &bundle).unwrap();
    assert_eq!(
        shown(failed(), Some(Failure::Stranded)),
        (json!(false), Value::Null),
        "put back by hand before any check"
    );
    assert_eq!(
        shown(failed(), Some(Failure::NotReplaced)),
        (json!(false), json!({ "code": "not_replaced" }))
    );
    assert_eq!(shown(State::UpToDate, None), (json!(false), Value::Null));
}

#[test]
fn the_app_quits_only_once_a_restart_it_asked_for_has_begun() {
    for state in every_state() {
        let installing = matches!(state, State::Installing { .. });
        assert_eq!(quits(true, &state), installing, "{}", state_name(&state));
        assert!(!quits(false, &state), "not asked: {}", state_name(&state));
    }
}

#[test]
fn the_hours_between_checks_are_kept_between_an_hour_and_a_week() {
    let every = |hours| {
        UpdateSettings {
            check_every_hours: hours,
            ..UpdateSettings::default()
        }
        .service()
        .every_hours
    };
    assert_eq!(
        [
            every(0),
            every(1),
            every(24),
            every(168),
            every(169),
            every(u32::MAX)
        ],
        [1, 1, 24, 168, 168, 168]
    );
    let defaults = UpdateSettings::default().service();
    assert_eq!(
        defaults,
        service::Settings {
            check: true,
            every_hours: 24,
            automatic: false,
        }
    );
}

#[test]
fn the_settings_take_only_an_hour_to_a_week_and_only_from_the_user() {
    let registry = crate::settings_commands::tests::registry();
    let hours = setting::find(&registry, "update.check_every_hours").unwrap();
    for (value, valid) in [
        (0, false),
        (1, true),
        (24, true),
        (168, true),
        (169, false),
        (-1, false),
    ] {
        assert_eq!(
            setting::validate(hours, &json!(value)).is_ok(),
            valid,
            "{value}"
        );
    }
    for name in [
        "update.check",
        "update.check_every_hours",
        "update.automatic",
    ] {
        let spec = setting::find(&registry, name).unwrap();
        assert_eq!(spec.protection, Protection::UserOnly, "{name}");
        for privacy_write in [false, true] {
            assert_eq!(
                setting::check_write(spec, Caller::Cli, privacy_write),
                Ok(()),
                "{name}"
            );
            let refusal = setting::check_write(spec, Caller::Mcp, privacy_write).unwrap_err();
            assert!(refusal.starts_with("Refused:"), "{refusal}");
            assert!(refusal.contains(&format!("`{name}`")), "{refusal}");
        }
    }
}

#[test]
fn a_config_section_reads_with_defaults_for_missing_keys() {
    let mut settings = toolcrab_core::Settings::default();
    settings.set_key(SECTION, "check", false);
    settings.set_key(SECTION, "check_every_hours", 6);
    let section = settings.section::<UpdateSettings>(SECTION).unwrap();
    assert_eq!(
        section,
        UpdateSettings {
            check: false,
            check_every_hours: 6,
            automatic: false,
        }
    );
    let none = toolcrab_core::Settings::default();
    assert_eq!(
        none.section::<UpdateSettings>(SECTION).unwrap(),
        UpdateSettings::default()
    );
}

#[test]
fn only_the_user_runs_the_commands_that_change_the_program() {
    let specs = specs();
    let user_only: Vec<&str> = specs
        .iter()
        .filter(|spec| spec.rules.user_only)
        .map(|spec| spec.name.as_str())
        .collect();
    assert_eq!(user_only, [INSTALL, SKIP, LATER, RESTART, CANCEL]);
    let open = |name: &str| specs.iter().find(|spec| spec.name == name).unwrap();
    assert_eq!(open(STATUS).effect, Effect::ReadOnly);
    assert_eq!(open(CHECK).effect, Effect::ReadOnly);
    assert_eq!(open(CHECK).params["x-open-world"], json!(true));
    for spec in &specs {
        assert!(handles(&spec.name), "{}", spec.name);
    }
    assert!(!handles("update.list"));
}

#[test]
fn a_development_build_is_unmanaged_and_an_update_test_build_is_not_taken_for_one() {
    assert_eq!(install::kind(&facts(false)), Install::Unmanaged);
    let test_build = facts(true);
    assert!(!test_build.debug_build && !test_build.cargo_run);
    assert_eq!(
        install::kind(&test_build),
        Install::Unmanaged,
        "still under target/: only a packaged test build updates"
    );
}

/// A temp folder, without links in its path, with a fake app bundle in it, and the program in the
/// bundle.
#[cfg(target_os = "macos")]
fn fake_app(name: &str) -> (toolcrab_core::testing::TempDir, PathBuf, PathBuf) {
    let temp = toolcrab_core::testing::TempDir::new(name);
    let dir = std::fs::canonicalize(temp.join("")).unwrap();
    let program = dir.join("Toolcrab.app/Contents/MacOS/toolcrab");
    std::fs::create_dir_all(program.parent().unwrap()).unwrap();
    std::fs::write(&program, "x").unwrap();
    (temp, dir, program)
}

#[cfg(target_os = "macos")]
#[test]
fn an_app_started_through_a_link_is_the_app_that_the_link_leads_to() {
    use std::os::unix::fs::symlink;

    let (_temp, dir, program) = fake_app("update-linked-app");
    let bundle = dir.join("Toolcrab.app");
    let bin = dir.join("bin");
    std::fs::create_dir(&bin).unwrap();
    symlink(&program, bin.join("toolcrab")).unwrap();
    symlink("toolcrab", bin.join("again")).unwrap();
    symlink(&bundle, bin.join("Linked.app")).unwrap();
    let good = BundleFacts {
        translocated: false,
        read_only_volume: false,
        folder_writable: true,
        signed_by_us: true,
    };
    for started in [
        program.clone(),
        bin.join("toolcrab"),
        bin.join("again"),
        bin.join("Linked.app/Contents/MacOS/toolcrab"),
    ] {
        let seen = facts_of(started.clone(), true, |exe| {
            assert_eq!(exe, program, "the probe looks at the program itself");
            Some(good)
        });
        let app = MacApp {
            bundle: bundle.clone(),
            in_place: true,
        };
        assert_eq!(install::kind(&seen), Install::MacApp(app), "{started:?}");
        let probed = facts_of(started.clone(), true, bundle_facts).bundle;
        let unsigned = BundleFacts {
            signed_by_us: false,
            ..good
        };
        assert_eq!(probed, Some(unsigned), "{started:?}");
    }
}

#[cfg(target_os = "macos")]
#[test]
fn a_path_that_leads_to_no_app_is_taken_as_it_is() {
    use std::os::unix::fs::symlink;

    let (_temp, dir, program) = fake_app("update-dead-link");
    let kind_of = |started: &Path| {
        let seen = facts_of(started.to_path_buf(), true, bundle_facts);
        install::kind(&seen)
    };
    let (dead, one, two) = (dir.join("dead"), dir.join("one"), dir.join("two"));
    symlink(dir.join("nowhere"), &dead).unwrap();
    symlink(&two, &one).unwrap();
    symlink(&one, &two).unwrap();
    let (loose, linked) = (dir.join("loose"), dir.join("linked"));
    std::fs::write(&loose, "x").unwrap();
    symlink(&loose, &linked).unwrap();
    for started in [&dead, &one, &loose, &linked, Path::new("")] {
        assert_eq!(kind_of(started), Install::Unmanaged, "{started:?}");
    }
    std::fs::remove_file(&program).unwrap();
    let app = MacApp {
        bundle: dir.join("Toolcrab.app"),
        in_place: false,
    };
    assert_eq!(kind_of(&program), Install::MacApp(app), "gone since");
}

#[test]
fn the_test_server_replaces_github_only_in_an_update_test_build() {
    let pointed =
        |url: &'static str| move |name: &str| (name == TEST_URL_VAR).then(|| url.to_string());
    let source = source(test_url(pointed("http://127.0.0.1:8123")));
    if cfg!(feature = "update-test") {
        assert_eq!(source.api_base, "http://127.0.0.1:8123");
        assert_eq!(
            source.list_url(),
            "http://127.0.0.1:8123/repos/toolcrab/toolcrab/releases?per_page=10"
        );
    } else {
        assert_eq!(source, Source::default(), "the variable is ignored");
    }
    assert_eq!(test_url(pointed("  ")), None, "blank: GitHub");
    assert_eq!(test_url(|_| None), None);
    assert_eq!(Source::default().api_base, "https://api.github.com");
}

#[test]
fn the_running_version_is_the_package_version() {
    assert_eq!(running().to_string(), env!("CARGO_PKG_VERSION"));
}

/// The facts of a release build of `os` whose program is `exe`.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn released(os: Os, exe: &str) -> ProgramFacts {
    ProgramFacts {
        os,
        debug_build: false,
        cargo_run: false,
        exe: exe.into(),
        appimage: None,
        uninstaller_beside_exe: false,
        bundle: None,
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn installed_mac_app(bundle: Option<BundleFacts>) -> ProgramFacts {
    let exe = "/Applications/Toolcrab.app/Contents/MacOS/toolcrab";
    ProgramFacts {
        bundle,
        ..released(Os::MacOs, exe)
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn only_an_installed_copy_that_is_no_test_build_may_be_watched() {
    let deb = released(Os::Linux, "/usr/bin/toolcrab");
    let appimage = ProgramFacts {
        appimage: Some("/home/me/T.AppImage".into()),
        ..released(Os::Linux, "/tmp/.mount_T/usr/bin/toolcrab")
    };
    let mac = installed_mac_app(Some(BundleFacts {
        folder_writable: true,
        signed_by_us: true,
        ..BundleFacts::default()
    }));
    for installed in [&deb, &appimage, &mac] {
        assert!(watched(installed, false), "{installed:?}");
        assert!(!watched(installed, true), "update-test: {installed:?}");
        let debug = ProgramFacts {
            debug_build: true,
            ..installed.clone()
        };
        assert!(!watched(&debug, false), "{debug:?}");
        let cargo_run = ProgramFacts {
            cargo_run: true,
            ..installed.clone()
        };
        assert!(!watched(&cargo_run, false), "{cargo_run:?}");
    }
    let in_target = ProgramFacts {
        exe: "/src/target/release/Toolcrab.app/Contents/MacOS/toolcrab".into(),
        ..mac
    };
    let windows = ProgramFacts {
        uninstaller_beside_exe: true,
        ..released(Os::Windows, "C:\\Toolcrab\\toolcrab.exe")
    };
    for other in [
        in_target,
        released(Os::Linux, "/src/target/release/toolcrab"),
        released(Os::Linux, "/home/me/bin/toolcrab"),
        released(Os::MacOs, "/usr/local/bin/toolcrab"),
        windows,
    ] {
        assert!(!watched(&other, false), "{other:?}");
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn a_mac_app_may_be_watched_by_its_signature_and_not_by_its_folder() {
    for (signed_by_us, folder_writable) in
        [(true, true), (true, false), (false, true), (false, false)]
    {
        let app = installed_mac_app(Some(BundleFacts {
            folder_writable,
            signed_by_us,
            ..BundleFacts::default()
        }));
        assert_eq!(watched(&app, false), signed_by_us, "{app:?}");
    }
    assert!(!watched(&installed_mac_app(None), false));
}
