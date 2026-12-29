use super::*;

const NEVER_REMOVED: [Presence; 2] = [Presence::Present, Presence::Unreadable];

fn gone() -> Facts {
    Facts {
        program: Presence::Missing,
        same_file: Lookup::Nothing,
        app_at_known_place: Lookup::Nothing,
        stranded: Lookup::Nothing,
        volume: Volume::Mounted,
    }
}

fn in_trash() -> Facts {
    Facts {
        same_file: Lookup::Found(Place::Trash),
        ..gone()
    }
}

fn present() -> Facts {
    Facts {
        program: Presence::Present,
        ..gone()
    }
}

fn moved() -> Facts {
    Facts {
        same_file: Lookup::Found(Place::At("moved".into())),
        ..gone()
    }
}

fn unreadable() -> Facts {
    Facts {
        program: Presence::Unreadable,
        ..gone()
    }
}

fn away() -> Facts {
    Facts {
        volume: Volume::Away,
        ..gone()
    }
}

fn stranded() -> Facts {
    Facts {
        stranded: Lookup::Found("aside".into()),
        ..gone()
    }
}

fn exit(reason: NotRemoved) -> Step {
    Step::Exit(ExitReason::NotRemoved(reason))
}

fn not_removed() -> Vec<(Facts, NotRemoved)> {
    let with = |change: fn(&mut Facts)| {
        let mut facts = in_trash();
        change(&mut facts);
        facts
    };
    vec![
        (present(), NotRemoved::Back),
        (moved(), NotRemoved::Moved("moved".into())),
        (
            with(|facts| facts.app_at_known_place = Lookup::Found("Applications".into())),
            NotRemoved::Moved("Applications".into()),
        ),
        (stranded(), NotRemoved::Stranded("aside".into())),
        (away(), NotRemoved::VolumeAway),
        (unreadable(), NotRemoved::Unknown),
        (
            with(|facts| facts.volume = Volume::Unreadable),
            NotRemoved::Unknown,
        ),
        (
            with(|facts| facts.same_file = Lookup::Unreadable),
            NotRemoved::Unknown,
        ),
        (
            with(|facts| facts.app_at_known_place = Lookup::Unreadable),
            NotRemoved::Unknown,
        ),
        (
            with(|facts| facts.stranded = Lookup::Unreadable),
            NotRemoved::Unknown,
        ),
    ]
}

/// Looks at the same facts, waiting as told, until a step other than a wait.
fn wait_out(mut step: Step, facts: &Facts, now: &mut Instant) -> Step {
    while let Step::LookAgainIn(wait, watching) = step {
        assert!(!wait.is_zero() && wait <= LOOK_WHILE_MISSING, "{wait:?}");
        *now += wait;
        step = watching.look(facts, *now);
    }
    step
}

fn question() -> Question {
    let mut now = Instant::now();
    let first = Watching::begin().look(&gone(), now);
    match wait_out(first, &gone(), &mut now) {
        Step::Ask(Removal::Gone, question) => question,
        step => panic!("no question: {step:?}"),
    }
}

fn once_more(step: Step, facts: &Facts) -> Step {
    match step {
        Step::LookOnceMore(last) | Step::CloseQuestion(last) => last.look(facts, Instant::now()),
        step => panic!("no last look: {step:?}"),
    }
}

fn waits_in_full(step: &Step) -> bool {
    matches!(step, Step::LookAgainIn(LOOK_WHILE_MISSING, _))
}

#[test]
fn only_a_program_in_the_trash_or_gone_is_removed() {
    assert_eq!(classify(&gone()), Verdict::Removed(Removal::Gone));
    assert_eq!(classify(&in_trash()), Verdict::Removed(Removal::InTrash));
    for (facts, reason) in not_removed() {
        assert_eq!(classify(&facts), Verdict::NotRemoved(reason), "{facts:?}");
    }
}

#[test]
fn a_found_copy_outweighs_what_cannot_be_read() {
    let blind = Facts {
        program: Presence::Unreadable,
        same_file: Lookup::Unreadable,
        app_at_known_place: Lookup::Found("Applications".into()),
        stranded: Lookup::Unreadable,
        volume: Volume::Away,
    };
    assert_eq!(
        classify(&blind),
        Verdict::NotRemoved(NotRemoved::Moved("Applications".into()))
    );
    let update_moved_it_aside = Facts {
        stranded: Lookup::Found("aside".into()),
        ..moved()
    };
    assert_eq!(
        classify(&update_moved_it_aside),
        Verdict::NotRemoved(NotRemoved::Stranded("aside".into()))
    );
}

#[test]
fn every_state_is_judged_only_after_the_wait() {
    for (facts, reason) in not_removed() {
        let start = Instant::now();
        let mut now = start;
        let first = Watching::begin().look(&facts, now);
        let judged = wait_out(first, &facts, &mut now);
        let expected = if reason == NotRemoved::Back {
            Duration::ZERO
        } else {
            GONE_AFTER
        };
        assert_eq!(now - start, expected, "{facts:?}");
        assert_eq!(once_more(judged, &facts), exit(reason), "{facts:?}");
    }
    for (facts, removal) in [(gone(), Removal::Gone), (in_trash(), Removal::InTrash)] {
        let start = Instant::now();
        let mut now = start;
        let first = Watching::begin().look(&facts, now);
        let judged = wait_out(first, &facts, &mut now);
        assert_eq!(now - start, GONE_AFTER);
        assert_eq!(judged, Step::Ask(removal, Question(())));
    }
}

#[test]
fn the_question_comes_at_thirty_seconds_and_not_before() {
    let start = Instant::now();
    let after = |time| match Watching::begin().look(&gone(), start) {
        Step::LookAgainIn(_, watching) => watching.look(&gone(), start + time),
        step => panic!("judged at once: {step:?}"),
    };
    let millisecond = Duration::from_millis(1);
    assert!(matches!(
        after(GONE_AFTER - millisecond),
        Step::LookAgainIn(wait, _) if wait == millisecond
    ));
    assert!(matches!(after(GONE_AFTER), Step::Ask(..)));
    assert!(matches!(after(GONE_AFTER * 100), Step::Ask(..)));
}

#[test]
fn one_look_that_is_not_missing_starts_the_wait_again() {
    for seen in NEVER_REMOVED {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut step = Watching::begin().look(&gone(), start);
        let look = Facts {
            program: seen,
            ..gone()
        };
        for (facts, time) in [(&look, at(29)), (&gone(), at(30)), (&gone(), at(59))] {
            step = match step {
                Step::LookAgainIn(_, watching) => watching.look(facts, time),
                Step::LookOnceMore(last) => last.look(facts, time),
                step => panic!("{seen:?}: {step:?}"),
            };
        }
        let Step::LookAgainIn(wait, watching) = step else {
            panic!("{seen:?}: asked after 29 s: {step:?}");
        };
        assert_eq!(wait, Duration::from_secs(1), "{seen:?}");
        assert!(matches!(watching.look(&gone(), at(60)), Step::Ask(..)));
    }
}

#[test]
fn a_clock_that_goes_back_only_makes_the_wait_longer() {
    let start = Instant::now() + GONE_AFTER;
    let Step::LookAgainIn(_, watching) = Watching::begin().look(&gone(), start) else {
        panic!("judged at once");
    };
    assert!(waits_in_full(&watching.look(&gone(), start - GONE_AFTER)));
}

#[test]
fn an_open_question_closes_when_the_program_is_not_removed_any_more() {
    for (facts, reason) in not_removed() {
        let step = question().look(&facts);
        if reason == NotRemoved::Unknown {
            assert_eq!(step, Step::KeepAsking(LOOK_WHILE_ASKING, Question(())));
        } else {
            assert!(matches!(step, Step::CloseQuestion(_)), "{facts:?}");
            assert_eq!(once_more(step, &facts), exit(reason));
        }
    }
    for facts in [gone(), in_trash()] {
        assert_eq!(
            question().look(&facts),
            Step::KeepAsking(LOOK_WHILE_ASKING, Question(()))
        );
    }
}

#[test]
fn remove_cleans_up_only_when_the_program_is_still_removed() {
    for facts in [gone(), in_trash()] {
        let Step::CleanUp(permit) = question().answered(Answer::Remove, &facts) else {
            panic!("no clean-up: {facts:?}");
        };
        assert_eq!(permit.cleaned_up(), Step::RemoveWatcher);
    }
    for (facts, reason) in not_removed() {
        let step = question().answered(Answer::Remove, &facts);
        assert_eq!(once_more(step, &facts), exit(reason), "{facts:?}");
    }
}

#[test]
fn keep_everything_only_removes_the_watcher() {
    for facts in [gone(), in_trash(), present(), unreadable()] {
        assert_eq!(
            question().answered(Answer::KeepEverything, &facts),
            Step::RemoveWatcher
        );
    }
}

#[test]
fn a_question_without_an_answer_changes_nothing_and_is_not_asked_again_now() {
    for why in [Unanswered::NoWindow, Unanswered::NoAnswer] {
        for facts in [gone(), in_trash()] {
            assert_eq!(
                once_more(question().unanswered(why), &facts),
                Step::Exit(ExitReason::Unanswered(why))
            );
        }
        assert_eq!(
            once_more(question().unanswered(why), &present()),
            exit(NotRemoved::Back)
        );
    }
}

#[test]
fn the_last_look_catches_a_removal() {
    for (facts, _) in not_removed() {
        let mut now = Instant::now();
        let first = Watching::begin().look(&facts, now);
        let judged = wait_out(first, &facts, &mut now);
        let step = once_more(judged, &in_trash());
        assert!(waits_in_full(&step), "{facts:?}: {step:?}");
    }
    let closed = question().look(&present());
    assert!(waits_in_full(&once_more(closed, &gone())));
}

#[test]
fn a_program_that_goes_at_the_last_look_gets_the_whole_wait() {
    for facts in [moved(), away(), stranded(), unreadable()] {
        let step = Watching::begin().look(&present(), Instant::now());
        assert!(waits_in_full(&once_more(step, &facts)), "{facts:?}");
    }
}

#[test]
fn a_last_look_that_finds_another_reason_ends_with_that_one() {
    let closed = question().look(&moved());
    assert_eq!(once_more(closed, &away()), exit(NotRemoved::VolumeAway));
}

/// A xorshift generator: the same numbers in every run.
struct Numbers(u64);

impl Numbers {
    fn below(&mut self, end: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 32) as usize % end
    }
}

#[test]
fn no_run_of_facts_asks_too_early_or_cleans_up_without_remove() {
    let others: Vec<Facts> = not_removed().into_iter().map(|(facts, _)| facts).collect();
    let (mut asked, mut cleaned) = (0, 0);
    for seed in 1..=2_000 {
        let mut numbers = Numbers(seed * 0x9E37_79B9);
        let may_remove = seed % 2 == 0;
        let mut now = Instant::now();
        let mut missing_since = None;
        let mut step = Step::LookAgainIn(Duration::ZERO, Watching::begin());
        for _ in 0..200 {
            let facts = match numbers.below(40) {
                0 => others[numbers.below(others.len())].clone(),
                roll if roll % 2 == 0 => in_trash(),
                _ => gone(),
            };
            if let Step::LookAgainIn(wait, _) | Step::KeepAsking(wait, _) = &step {
                now += *wait;
            }
            if facts.program == Presence::Missing {
                missing_since.get_or_insert(now);
            } else {
                missing_since = None;
            }
            step = match step {
                Step::LookAgainIn(_, watching) => watching.look(&facts, now),
                Step::LookOnceMore(last) | Step::CloseQuestion(last) => last.look(&facts, now),
                Step::Ask(_, question) | Step::KeepAsking(_, question) => match numbers.below(8) {
                    0 if may_remove => {
                        let step = question.answered(Answer::Remove, &facts);
                        let removed = matches!(classify(&facts), Verdict::Removed(_));
                        assert_eq!(matches!(step, Step::CleanUp(_)), removed);
                        step
                    }
                    1 => question.answered(Answer::KeepEverything, &facts),
                    2 => question.unanswered(Unanswered::NoAnswer),
                    3 => question.unanswered(Unanswered::NoWindow),
                    _ => question.look(&facts),
                },
                Step::CleanUp(permit) => {
                    assert!(may_remove, "a clean-up without the answer Remove");
                    cleaned += 1;
                    permit.cleaned_up()
                }
                Step::RemoveWatcher | Step::Exit(_) => break,
            };
            if let Step::Ask(..) = &step {
                asked += 1;
                let since = missing_since.expect("asked about a program that is not missing");
                assert!(now - since >= GONE_AFTER, "asked after {:?}", now - since);
            }
        }
    }
    assert!(
        asked > 500 && cleaned > 50,
        "{asked} asked, {cleaned} cleaned"
    );
}
