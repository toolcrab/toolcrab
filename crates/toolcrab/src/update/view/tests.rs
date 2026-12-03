use std::sync::Arc;

use toolcrab_core::notice::{Glyph, Label, Priority, Pulse, Tone};
use toolcrab_ui::i18n::{LANGUAGES, text_in};
use toolcrab_update::install::PageReason;
use toolcrab_update::machine::{Notice, State};
use toolcrab_update::notes::Line;
use toolcrab_update::service::{Failure, Offer, Status};
use toolcrab_update::version::Version;

use super::*;

const NOW: u64 = 1_800_000_000;

fn v(text: &str) -> Version {
    Version::parse(text).unwrap()
}

fn offer() -> Arc<Offer> {
    Arc::new(Offer {
        version: v("0.2.0"),
        notes: vec![
            Line::Heading("Added".into()),
            Line::Bullet("Dictation".into()),
        ],
        page_url: "https://github.com/toolcrab/toolcrab/releases/tag/v0.2.0".into(),
    })
}

fn status(state: State) -> Status {
    let offered = matches!(
        state,
        State::Available { .. }
            | State::Downloading { .. }
            | State::Ready { .. }
            | State::DownloadFailed { .. }
            | State::Installing { .. }
    );
    Status {
        state,
        offer: offered.then(offer),
        page_only: None,
        snoozed: false,
        last_check: None,
        error: None,
        notice: None,
    }
}

fn every_state() -> Vec<State> {
    let version = v("0.2.0");
    vec![
        State::Idle,
        State::Checking { asked: true },
        State::Checking { asked: false },
        State::UpToDate,
        State::Available {
            version: version.clone(),
        },
        State::CheckFailed,
        State::Downloading {
            version: version.clone(),
            done: 5,
            total: 10,
        },
        State::Ready {
            version: version.clone(),
        },
        State::DownloadFailed {
            version: version.clone(),
        },
        State::Installing {
            version: version.clone(),
        },
        State::Pending {
            version: version.clone(),
        },
        State::Updated {
            version: version.clone(),
        },
        State::InstallFailed { version },
    ]
}

fn actions(status: &Status) -> Vec<Action> {
    panel(status, true, NOW).actions
}

#[test]
fn each_state_offers_only_the_buttons_that_fit_it() {
    use Action::*;
    let expected: [(&str, &[Action], bool); 13] = [
        ("idle", &[], true),
        ("checking", &[], true),
        ("checking", &[], true),
        ("up_to_date", &[], true),
        ("available", &[Update, Later, Skip], true),
        ("check_failed", &[], true),
        ("downloading", &[Cancel], false),
        ("ready", &[Restart, Later], false),
        ("download_failed", &[TryAgain, Later, Skip], true),
        ("installing", &[], false),
        ("pending", &[], false),
        ("updated", &[], true),
        ("install_failed", &[], true),
    ];
    for (state, (name, buttons, check_now)) in every_state().into_iter().zip(expected) {
        assert_eq!(super::super::state_name(&state), name);
        let shown = panel(&status(state), true, NOW);
        assert_eq!(shown.actions, buttons, "{name}");
        assert_eq!(shown.check_now, check_now, "{name}");
    }
}

#[test]
fn every_button_is_a_request_the_worker_takes_in_that_state() {
    for state in every_state() {
        for snoozed in [false, true] {
            for page_only in [None, Some(PageReason::Manual)] {
                let mut status = status(state.clone());
                status.snoozed = snoozed;
                status.page_only = page_only;
                for action in actions(&status) {
                    if let Some(request) = action.request() {
                        assert!(
                            super::super::fits(request, &status, true).is_ok(),
                            "{action:?} in {state:?}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn an_update_toolcrab_cannot_install_opens_the_page_and_says_why() {
    for reason in [
        PageReason::Manual,
        PageReason::NoAsset,
        PageReason::NoSums,
        PageReason::NotWritable,
        PageReason::AppLocation,
    ] {
        let mut available = status(State::Available {
            version: v("0.2.0"),
        });
        available.page_only = Some(reason);
        let shown = panel(&available, true, NOW);
        assert_eq!(
            shown.actions,
            [Action::OpenPage, Action::Later, Action::Skip],
            "{reason:?}"
        );
        assert_eq!(shown.detail, Some(Detail::Page(reason)));
        assert!(
            shown.detail_text().unwrap().contains("download page"),
            "{reason:?}"
        );
    }
    let keys: Vec<&str> = [
        PageReason::Manual,
        PageReason::NoAsset,
        PageReason::NoSums,
        PageReason::NotWritable,
        PageReason::AppLocation,
    ]
    .map(page_key)
    .to_vec();
    let mut unique = keys.clone();
    unique.dedup();
    assert_eq!(unique.len(), 5, "each reason has its own sentence");
}

#[test]
fn a_snoozed_offer_has_no_later_and_is_still_on_the_page() {
    let mut available = status(State::Available {
        version: v("0.2.0"),
    });
    available.snoozed = true;
    let shown = panel(&available, true, NOW);
    assert_eq!(shown.actions, [Action::Update, Action::Skip]);
    assert!(shown.offer.is_some());
    let mut ready = status(State::Ready {
        version: v("0.2.0"),
    });
    ready.snoozed = true;
    assert_eq!(actions(&ready), [Action::Restart]);
}

#[test]
fn an_available_state_without_an_offer_offers_nothing_to_press() {
    let mut available = status(State::Available {
        version: v("0.2.0"),
    });
    available.offer = None;
    assert!(actions(&available).is_empty());
    let mut failed = status(State::DownloadFailed {
        version: v("0.2.0"),
    });
    failed.offer = None;
    assert!(actions(&failed).is_empty());
}

fn downloading(done: u64, total: u64) -> Progress {
    panel(
        &status(State::Downloading {
            version: v("0.2.0"),
            done,
            total,
        }),
        true,
        NOW,
    )
    .progress
    .unwrap()
}

#[test]
fn the_progress_handles_an_unknown_total_a_start_an_end_and_an_overrun() {
    let unknown = downloading(1_500_000, 0);
    assert_eq!(unknown.fraction, None);
    assert_eq!(unknown.done, 1_500_000);
    assert!(unknown.text().contains("downloaded"), "{}", unknown.text());
    let start = downloading(0, 0);
    assert_eq!(start.fraction, None);
    assert_eq!(downloading(0, 100).fraction, Some(0.0));
    assert_eq!(downloading(50, 100).fraction, Some(0.5));
    assert_eq!(downloading(100, 100).fraction, Some(1.0));
    let over = downloading(150, 100);
    assert_eq!((over.done, over.fraction), (100, Some(1.0)));
    assert!(
        downloading(1, 3).text().starts_with("33"),
        "floored, not rounded"
    );
    assert!(downloading(2, 3).text().starts_with("66"));
    assert!(
        panel(
            &status(State::Ready {
                version: v("0.2.0")
            }),
            true,
            NOW
        )
        .progress
        .is_none()
    );
}

#[test]
fn a_failure_reads_as_its_own_sentence_only_in_a_failed_state() {
    let failures = [
        Failure::Offline,
        Failure::RateLimited { until: NOW + 60 },
        Failure::Server(503),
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
    let mut sentences = Vec::new();
    for failure in failures {
        for state in [
            State::CheckFailed,
            State::DownloadFailed {
                version: v("0.2.0"),
            },
            State::InstallFailed {
                version: v("0.2.0"),
            },
        ] {
            let mut failed = status(state);
            failed.error = Some(failure);
            let shown = panel(&failed, true, NOW);
            assert_eq!(shown.detail, Some(Detail::Failure(failure)));
            sentences.push(shown.detail_text().unwrap());
        }
        let mut stale = status(State::UpToDate);
        stale.error = Some(failure);
        assert_eq!(panel(&stale, true, NOW).detail, None, "{failure:?}");
    }
    let server = &sentences[6];
    assert!(server.contains("503"), "{server}");
    sentences.sort();
    sentences.dedup();
    assert_eq!(sentences.len(), failures.len(), "{sentences:?}");
    assert_eq!(panel(&status(State::CheckFailed), true, NOW).detail, None);
}

#[test]
fn the_state_line_names_the_version_and_the_idle_line_follows_the_setting() {
    for state in every_state() {
        let (key, version) = line_key(&state, true);
        let line = panel(&status(state.clone()), true, NOW).line();
        assert_ne!(line, key, "{key} has a text");
        assert_eq!(
            version.is_some(),
            line.contains("0.2.0"),
            "{state:?}: {line}"
        );
    }
    assert_eq!(
        panel(
            &status(State::Updated {
                version: v("0.2.0")
            }),
            true,
            NOW
        )
        .line(),
        "Toolcrab was updated to 0.2.0."
    );
    assert_ne!(
        line_key(&State::Idle, true).0,
        line_key(&State::Idle, false).0
    );
}

#[test]
fn the_last_check_reads_as_a_time_ago_and_never_in_the_future() {
    let mut checked = status(State::UpToDate);
    assert_eq!(panel(&checked, true, NOW).checked_text(), None);
    checked.last_check = Some(NOW - 5 * 60);
    let shown = panel(&checked, true, NOW);
    assert_eq!(shown.checked_ago, Some(300));
    assert_eq!(shown.checked_text().unwrap(), "Last checked 5 min ago");
    checked.last_check = Some(NOW + 3600);
    assert_eq!(
        panel(&checked, true, NOW).checked_ago,
        Some(0),
        "clock went back"
    );
}

fn ids(status: &Status, managed: bool, seen: u64) -> Vec<&'static str> {
    attention_items(Some(status), managed, seen)
        .iter()
        .map(|item| item.id)
        .collect()
}

#[test]
fn an_offer_and_a_ready_update_ask_for_attention_until_put_off() {
    let mut available = status(State::Available {
        version: v("0.2.0"),
    });
    let items = attention_items(Some(&available), true, 0);
    assert_eq!(items.len(), 1);
    let item = &items[0];
    assert_eq!(
        (item.id, item.severity, item.target),
        (
            "update.available",
            Severity::Warning,
            Target::SettingsPage(PAGE)
        )
    );
    assert_eq!(item.text, "A new version of Toolcrab is available");
    available.snoozed = true;
    assert!(ids(&available, true, 0).is_empty());
    available.snoozed = false;
    available.offer = None;
    assert!(ids(&available, true, 0).is_empty(), "nothing to show");
    let mut ready = status(State::Ready {
        version: v("0.2.0"),
    });
    assert_eq!(ids(&ready, true, 0), ["update.ready"]);
    ready.snoozed = true;
    assert!(ids(&ready, true, 0).is_empty());
    for state in [
        State::Idle,
        State::Checking { asked: true },
        State::UpToDate,
        State::Downloading {
            version: v("0.2.0"),
            done: 1,
            total: 2,
        },
        State::Installing {
            version: v("0.2.0"),
        },
        State::Pending {
            version: v("0.2.0"),
        },
        State::Updated {
            version: v("0.2.0"),
        },
    ] {
        assert!(ids(&status(state.clone()), true, 0).is_empty(), "{state:?}");
    }
}

#[test]
fn a_failure_with_a_notice_shows_once_and_a_failed_timed_check_stays_silent() {
    let mut check = status(State::CheckFailed);
    check.error = Some(Failure::Offline);
    assert!(
        ids(&check, true, 0).is_empty(),
        "a timed check gives no notice"
    );
    check.notice = Some((3, Notice::Available(v("0.2.0"))));
    assert!(
        ids(&check, true, 0).is_empty(),
        "an older notice of another kind"
    );
    check.notice = Some((4, Notice::CheckFailed));
    let items = attention_items(Some(&check), true, 3);
    assert_eq!(items.len(), 1);
    assert_eq!(
        (items[0].id, items[0].severity),
        ("update.failed", Severity::Error)
    );
    assert!(ids(&check, true, 4).is_empty(), "seen");
    assert!(ids(&check, true, 9).is_empty());
    for (state, notice) in [
        (
            State::DownloadFailed {
                version: v("0.2.0"),
            },
            Notice::DownloadFailed(v("0.2.0")),
        ),
        (
            State::InstallFailed {
                version: v("0.2.0"),
            },
            Notice::InstallFailed(v("0.2.0")),
        ),
    ] {
        let mut failed = status(state);
        failed.notice = Some((1, notice));
        assert_eq!(ids(&failed, true, 0), ["update.failed"]);
        assert!(ids(&failed, true, 1).is_empty());
        failed.notice = Some((2, Notice::CheckFailed));
        assert!(
            ids(&failed, true, 0).is_empty(),
            "the notice is not this state's"
        );
    }
}

#[test]
fn a_copy_that_does_not_update_has_no_items() {
    let mut ready = status(State::Ready {
        version: v("0.2.0"),
    });
    ready.notice = Some((1, Notice::Ready(v("0.2.0"))));
    assert!(ids(&ready, false, 0).is_empty());
    assert!(attention_items(None, true, 0).is_empty());
}

/// The tone, the pulse and the text key of the island's activity for `status`.
fn raised(status: &Status, managed: bool, seen: u64) -> Option<(Tone, Pulse, Label)> {
    activity(Some(status), managed, seen).map(|activity| {
        let attention = activity.attention.unwrap();
        (attention.tone, attention.pulse, activity.text.unwrap())
    })
}

#[test]
fn the_island_activity_follows_the_attention_item_with_its_text_tone_and_target() {
    let mut available = status(State::Available {
        version: v("0.2.0"),
    });
    let shown = activity(Some(&available), true, 0).unwrap();
    assert_eq!(
        (shown.id, shown.glyph, shown.left, shown.priority),
        (ACTIVITY, Glyph::Update, None, Priority::Low)
    );
    let item = &attention_items(Some(&available), true, 0)[0];
    assert_eq!(shown.target, Some(item.target), "the quick strip's target");
    assert_eq!(
        toolcrab_island::ui::label_text(shown.text.as_ref().unwrap()),
        item.text,
        "the item's own text"
    );
    assert!(shown.shown_attention().is_some(), "explained by its text");
    assert_eq!(
        raised(&available, true, 0),
        Some((
            Tone::Info,
            Pulse::Once,
            Label::key("attention.update.available")
        ))
    );
    let ready = status(State::Ready {
        version: v("0.2.0"),
    });
    assert_eq!(
        raised(&ready, true, 0),
        Some((
            Tone::Info,
            Pulse::Once,
            Label::key("attention.update.ready")
        ))
    );
    let mut failed = status(State::DownloadFailed {
        version: v("0.2.0"),
    });
    failed.notice = Some((1, Notice::DownloadFailed(v("0.2.0"))));
    assert_eq!(
        raised(&failed, true, 0),
        Some((
            Tone::Error,
            Pulse::Once,
            Label::key("attention.update.failed")
        )),
        "the state changed: another tone"
    );
    assert_eq!(raised(&failed, true, 1), None, "the failure was seen");
    available.snoozed = true;
    assert_eq!(raised(&available, true, 0), None, "put off");
    assert_eq!(
        raised(&ready, false, 0),
        None,
        "a copy that does not update"
    );
    assert!(activity(None, true, 0).is_none(), "no worker");
}

#[test]
fn there_is_an_island_activity_exactly_when_there_is_an_item() {
    let mut raised = 0;
    for state in every_state() {
        for (notice, seen) in [(None, 0), (Some(1), 0), (Some(1), 1)] {
            let mut status = status(state.clone());
            status.notice = notice.map(|number| {
                let notice = match &state {
                    State::CheckFailed => Notice::CheckFailed,
                    State::DownloadFailed { version } => Notice::DownloadFailed(version.clone()),
                    State::InstallFailed { version } => Notice::InstallFailed(version.clone()),
                    _ => Notice::Available(v("0.2.0")),
                };
                (number, notice)
            });
            for snoozed in [false, true] {
                status.snoozed = snoozed;
                let items = attention_items(Some(&status), true, seen);
                let shown = activity(Some(&status), true, seen);
                assert_eq!(items.len(), usize::from(shown.is_some()), "{state:?}");
                if let (Some(item), Some(shown)) = (items.first(), shown) {
                    let tone = shown.attention.unwrap().tone;
                    let error = item.severity == Severity::Error;
                    assert_eq!(tone == Tone::Error, error, "{state:?}");
                    raised += 1;
                }
            }
        }
    }
    assert_eq!(
        raised, 12,
        "available and ready not put off, with each notice case; each failure unseen, put off or not"
    );
}

#[test]
fn every_update_text_reads_in_every_language() {
    let mut keys: Vec<&str> = every_state()
        .iter()
        .map(|state| line_key(state, true).0)
        .collect();
    keys.push(line_key(&State::Idle, false).0);
    keys.extend(
        [
            Failure::Offline,
            Failure::RateLimited { until: 0 },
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
        ]
        .map(failure_key),
    );
    keys.extend(
        [
            PageReason::Manual,
            PageReason::NoAsset,
            PageReason::NoSums,
            PageReason::NotWritable,
            PageReason::AppLocation,
        ]
        .map(page_key),
    );
    keys.extend([
        "attention.update.available",
        "attention.update.ready",
        "attention.update.failed",
    ]);
    for language in LANGUAGES {
        for key in &keys {
            let text = text_in(language.code, key, &[]);
            assert!(
                !text.is_empty() && text != *key,
                "{key} in {}",
                language.code
            );
            if language.code != "en" {
                assert_ne!(text, text_in("en", key, &[]), "{key} in {}", language.code);
            }
        }
    }
}
