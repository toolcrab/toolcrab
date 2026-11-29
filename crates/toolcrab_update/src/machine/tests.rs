use super::*;

fn v(text: &str) -> Version {
    Version::parse(text).unwrap()
}

fn offer() -> Version {
    v("1.1.0")
}

fn states() -> Vec<State> {
    let version = offer();
    vec![
        State::Idle,
        State::Checking { asked: false },
        State::Checking { asked: true },
        State::UpToDate,
        State::Available {
            version: version.clone(),
        },
        State::CheckFailed,
        State::Downloading {
            version: version.clone(),
            done: 10,
            total: 100,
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

fn events() -> Vec<Event> {
    vec![
        Event::TimerDue,
        Event::CheckAsked,
        Event::Checked {
            offer: None,
            automatic: false,
        },
        Event::Checked {
            offer: None,
            automatic: true,
        },
        Event::Checked {
            offer: Some(offer()),
            automatic: false,
        },
        Event::Checked {
            offer: Some(offer()),
            automatic: true,
        },
        Event::CheckFailed,
        Event::InstallAsked,
        Event::Progress {
            done: 20,
            total: 100,
        },
        Event::Downloaded,
        Event::DownloadFailed,
        Event::Cancel,
        Event::Later,
        Event::Skip,
        Event::RestartAsked,
        Event::Launched,
        Event::RunFailed,
        Event::Started { running: offer() },
        Event::Started {
            running: v("1.0.0"),
        },
        Event::Started {
            running: v("1.2.0"),
        },
    ]
}

type Transition = (State, Event, State, Vec<Effect>);

/// Every transition that changes something; any other pair of `states()` and `events()` must
/// be ignored.
fn transitions() -> Vec<Transition> {
    let version = offer();
    let available = State::Available {
        version: version.clone(),
    };
    let failed_download = State::DownloadFailed {
        version: version.clone(),
    };
    let ready = State::Ready {
        version: version.clone(),
    };
    let downloading = |done, total| State::Downloading {
        version: version.clone(),
        done,
        total,
    };
    let pending = State::Pending {
        version: version.clone(),
    };
    let mut list = Vec::new();

    for from in [
        State::Idle,
        State::UpToDate,
        State::CheckFailed,
        available.clone(),
        failed_download.clone(),
        State::Updated {
            version: version.clone(),
        },
        State::InstallFailed {
            version: version.clone(),
        },
    ] {
        list.push((
            from.clone(),
            Event::TimerDue,
            State::Checking { asked: false },
            vec![Effect::StartCheck],
        ));
        list.push((
            from,
            Event::CheckAsked,
            State::Checking { asked: true },
            vec![Effect::StartCheck],
        ));
    }

    for asked in [false, true] {
        let checking = State::Checking { asked };
        for automatic in [false, true] {
            list.push((
                checking.clone(),
                Event::Checked {
                    offer: None,
                    automatic,
                },
                State::UpToDate,
                vec![Effect::Persist(Record::LastCheck)],
            ));
        }
        list.push((
            checking.clone(),
            Event::Checked {
                offer: Some(version.clone()),
                automatic: false,
            },
            available.clone(),
            vec![
                Effect::Persist(Record::LastCheck),
                Effect::Notify(Notice::Available(version.clone())),
            ],
        ));
        list.push((
            checking.clone(),
            Event::Checked {
                offer: Some(version.clone()),
                automatic: true,
            },
            downloading(0, 0),
            vec![
                Effect::Persist(Record::LastCheck),
                Effect::StartDownload {
                    version: version.clone(),
                },
            ],
        ));
        let mut failed = vec![Effect::Persist(Record::LastCheck)];
        if asked {
            failed.push(Effect::Notify(Notice::CheckFailed));
        }
        list.push((checking, Event::CheckFailed, State::CheckFailed, failed));
    }

    for from in [available.clone(), failed_download.clone()] {
        list.push((
            from.clone(),
            Event::InstallAsked,
            downloading(0, 0),
            vec![Effect::StartDownload {
                version: version.clone(),
            }],
        ));
        list.push((
            from,
            Event::Skip,
            State::Idle,
            vec![Effect::Persist(Record::Skipped(version.clone()))],
        ));
    }
    for from in [available.clone(), failed_download.clone(), ready.clone()] {
        list.push((
            from.clone(),
            Event::Later,
            from,
            vec![Effect::Persist(Record::Snoozed(version.clone()))],
        ));
    }

    list.push((
        downloading(10, 100),
        Event::Progress {
            done: 20,
            total: 100,
        },
        downloading(20, 100),
        vec![],
    ));
    list.push((
        downloading(10, 100),
        Event::Downloaded,
        ready.clone(),
        vec![Effect::Notify(Notice::Ready(version.clone()))],
    ));
    list.push((
        downloading(10, 100),
        Event::DownloadFailed,
        failed_download,
        vec![Effect::Notify(Notice::DownloadFailed(version.clone()))],
    ));
    list.push((
        downloading(10, 100),
        Event::Cancel,
        available,
        vec![Effect::Cancel],
    ));

    list.push((
        ready.clone(),
        Event::RestartAsked,
        ready.clone(),
        vec![
            Effect::Persist(Record::Pending(version.clone())),
            Effect::RunPlan {
                version: version.clone(),
            },
        ],
    ));
    list.push((
        ready.clone(),
        Event::Launched,
        State::Installing {
            version: version.clone(),
        },
        vec![],
    ));
    list.push((
        ready,
        Event::RunFailed,
        State::InstallFailed {
            version: version.clone(),
        },
        vec![
            Effect::Persist(Record::PendingCleared),
            Effect::Notify(Notice::InstallFailed(version.clone())),
        ],
    ));

    let updated = vec![
        Effect::Persist(Record::PendingCleared),
        Effect::Notify(Notice::Updated(version.clone())),
    ];
    for running in [offer(), v("1.2.0")] {
        list.push((
            pending.clone(),
            Event::Started { running },
            State::Updated {
                version: version.clone(),
            },
            updated.clone(),
        ));
    }
    list.push((
        pending,
        Event::Started {
            running: v("1.0.0"),
        },
        State::InstallFailed {
            version: version.clone(),
        },
        vec![
            Effect::Persist(Record::PendingCleared),
            Effect::Notify(Notice::InstallFailed(version)),
        ],
    ));
    list
}

#[test]
fn every_listed_transition() {
    for (from, event, to, effects) in transitions() {
        assert_eq!(
            step(from.clone(), event.clone()),
            (to, effects),
            "{from:?} + {event:?}"
        );
    }
}

#[test]
fn every_other_event_is_ignored() {
    let listed = transitions();
    let mut ignored = 0;
    for state in states() {
        for event in events() {
            if listed.iter().any(|(s, e, ..)| *s == state && *e == event) {
                continue;
            }
            assert_eq!(
                step(state.clone(), event.clone()),
                (state.clone(), vec![]),
                "{state:?} + {event:?}"
            );
            ignored += 1;
        }
    }
    assert_eq!(
        listed.len() + ignored,
        states().len() * events().len(),
        "each pair once"
    );
}

#[test]
fn the_list_covers_every_state_and_event() {
    let listed = transitions();
    // `Installing` is the end: the program quits.
    let ends = |state: &State| matches!(state, State::Installing { .. });
    for state in states().into_iter().filter(|state| !ends(state)) {
        assert!(
            listed.iter().any(|(s, ..)| *s == state),
            "{state:?} never changes"
        );
    }
    for event in events() {
        assert!(
            listed.iter().any(|(_, e, ..)| *e == event),
            "{event:?} is never handled"
        );
    }
}

#[test]
fn automatic_downloads_but_never_restarts_by_itself() {
    let (state, effects) = step(
        State::Checking { asked: false },
        Event::Checked {
            offer: Some(offer()),
            automatic: true,
        },
    );
    assert!(effects.contains(&Effect::StartDownload { version: offer() }));
    let (state, _) = step(state, Event::Progress { done: 5, total: 0 });
    let (state, effects) = step(state, Event::Downloaded);
    assert_eq!(state, State::Ready { version: offer() });
    assert!(!effects.iter().any(|e| matches!(e, Effect::RunPlan { .. })));
    for event in events().into_iter().filter(|e| *e != Event::RestartAsked) {
        let (_, effects) = step(state.clone(), event.clone());
        assert!(
            !effects.iter().any(|e| matches!(e, Effect::RunPlan { .. })),
            "{event:?}"
        );
    }
}

#[test]
fn a_whole_update_by_hand() {
    let mut state = State::Idle;
    let mut all = Vec::new();
    for event in [
        Event::CheckAsked,
        Event::Checked {
            offer: Some(offer()),
            automatic: false,
        },
        Event::InstallAsked,
        Event::Progress {
            done: 50,
            total: 100,
        },
        Event::DownloadFailed,
        Event::InstallAsked,
        Event::Progress {
            done: 100,
            total: 100,
        },
        Event::Downloaded,
        Event::RestartAsked,
        Event::Launched,
    ] {
        let (next, effects) = step(state, event);
        state = next;
        all.extend(effects);
    }
    assert_eq!(state, State::Installing { version: offer() });
    assert_eq!(
        all.iter()
            .filter(|e| matches!(e, Effect::StartDownload { .. }))
            .count(),
        2
    );
    assert_eq!(all.last(), Some(&Effect::RunPlan { version: offer() }));
}

#[test]
fn progress_resets_on_a_new_download() {
    let (state, _) = step(
        State::DownloadFailed { version: offer() },
        Event::InstallAsked,
    );
    assert_eq!(
        state,
        State::Downloading {
            version: offer(),
            done: 0,
            total: 0
        }
    );
}

const HOUR: u64 = 3600;

#[test]
fn due_when_checks_are_on() {
    assert!(due(None, 0, true, 24), "first run");
    assert!(due(None, 1_700_000_000, true, 24), "first run");
    let last = 1_700_000_000;
    assert!(!due(Some(last), last, true, 24), "just checked");
    assert!(
        !due(Some(last), last + 24 * HOUR - 1, true, 24),
        "a second early"
    );
    assert!(
        due(Some(last), last + 24 * HOUR, true, 24),
        "exactly at the boundary"
    );
    assert!(due(Some(last), last + 24 * HOUR + 1, true, 24));
    assert!(
        due(Some(last), last + 400 * 24 * HOUR, true, 24),
        "long ago"
    );
    assert!(due(Some(last), last - 1, true, 24), "the clock went back");
    assert!(due(Some(u64::MAX), 0, true, 24), "the clock went far back");
    assert!(!due(Some(0), u64::MAX - 1, false, 24), "checks off");
}

#[test]
fn checks_off_is_never_due() {
    for last in [None, Some(0), Some(100)] {
        for now in [0, 50, 100, u64::MAX] {
            assert!(!due(last, now, false, 1));
        }
    }
}

#[test]
fn every_hours_is_kept_in_its_range() {
    let last = 1_000_000;
    assert!(!due(Some(last), last + HOUR - 1, true, 0), "0 counts as 1");
    assert!(due(Some(last), last + HOUR, true, 0));
    assert!(due(Some(last), last + HOUR, true, 1));
    assert!(!due(Some(last), last + 168 * HOUR - 1, true, 168));
    assert!(due(Some(last), last + 168 * HOUR, true, 168));
    assert!(
        due(Some(last), last + 168 * HOUR, true, u32::MAX),
        "above 168 counts as 168"
    );
    assert!(!due(Some(last), last + 168 * HOUR - 1, true, u32::MAX));
}
