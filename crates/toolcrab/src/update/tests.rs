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

/// One state of each kind.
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

/// The requests that fit `state`, by `fits`.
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
        status_json(&status(State::Idle), false)["managed"],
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
    let shown = status_json(&downloading, true);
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
            "progress": { "done": 512, "total": 2048 },
        })
    );
    let mut idle = status(State::Idle);
    idle.page_only = Some(PageReason::Manual);
    idle.error = Some(Failure::RateLimited { until: 42 });
    let shown = status_json(&idle, false);
    assert_eq!(shown["state"], json!("idle"));
    assert_eq!(shown["version"], Value::Null);
    assert_eq!(shown["offered"], Value::Null);
    assert_eq!(shown["page_only"], json!("manual"));
    assert_eq!(shown["progress"], Value::Null);
    assert_eq!(
        shown["error"],
        json!({ "code": "rate_limited", "until": 42 })
    );
    let updated = status_json(&status(State::Updated { version: v2() }), true);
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
    // The test binary is a debug build under target/, started by cargo.
    assert_eq!(install::kind(&facts(false)), Install::Unmanaged);
    let test_build = facts(true);
    assert!(!test_build.debug_build && !test_build.cargo_run);
    assert_eq!(
        install::kind(&test_build),
        Install::Unmanaged,
        "still under target/: only a packaged test build updates"
    );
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

#[test]
fn the_island_activity_is_set_once_per_change_and_cleared_when_the_item_goes() {
    use std::sync::Mutex;
    use toolcrab_core::notice::{Glance, Notifier, Tone};
    let notifier = Notifier::default();
    let got: Arc<Mutex<Vec<Glance>>> = Arc::default();
    let sink = got.clone();
    notifier.connect(Box::new(move |glance| sink.lock().unwrap().push(glance)));
    let take = || std::mem::take(&mut *got.lock().unwrap());
    let shown = |status: &Status| view::activity(Some(status), true, 0);

    raise(&notifier, None);
    assert!(take().is_empty(), "no item, nothing set: nothing to clear");

    let available = shown(&status(State::Available { version: v2() })).unwrap();
    raise(&notifier, Some(available.clone()));
    raise(&notifier, Some(available.clone()));
    assert_eq!(
        take(),
        [Glance::SetActivity(available)],
        "the same again sends nothing"
    );

    let mut failed = status(State::DownloadFailed { version: v2() });
    failed.notice = Some((1, toolcrab_update::machine::Notice::DownloadFailed(v2())));
    let failed = shown(&failed).unwrap();
    raise(&notifier, Some(failed.clone()));
    assert_eq!(take(), [Glance::SetActivity(failed.clone())]);
    assert_eq!(
        notifier.activities()[0].attention.map(|a| a.tone),
        Some(Tone::Error),
        "replaced in place with the new tone"
    );
    assert_eq!(notifier.activities().len(), 1);

    raise(&notifier, None);
    assert_eq!(take(), [Glance::ClearActivity(view::ACTIVITY)]);
    assert!(notifier.activities().is_empty());
    raise(&notifier, None);
    assert!(take().is_empty(), "cleared once");
}
