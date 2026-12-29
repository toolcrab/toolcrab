use toolcrab_platform::KeptFor;

use super::copies::Permissions;
use super::facts::{AgentFacts, BackupFact, EntrySeen, Facts, Left, Running, Seen};
use super::leftovers::{Fate, Leftover};
use super::plan::{Expect, Work, plan, plan_after_removal};
use super::plan_tests::{Fake, failure, results_of};
use super::program::{End, Program};
use super::*;
use crate::agents::backups::LeftTemp;
use crate::agents::{AGENTS, AgentId};

/// A computer on which every step of an uninstall has something to do.
fn everything() -> Facts {
    let agents = AGENTS.iter().map(|known| {
        let bridged = known.id == AgentId::ClaudeCode;
        let back = (Item::Bridge(known.id), Note::LineBack);
        AgentFacts {
            id: known.id,
            bridge: bridged.then_some(Seen::Ours),
            entry: Seen::Ours,
            notes: bridged.then_some(back).into_iter().collect(),
        }
    });
    Facts {
        agents: agents.collect(),
        temps: vec![LeftTemp::File("/t".into())],
        backups: vec![
            BackupFact {
                path: "/b".into(),
                left: Left::Nothing,
            },
            BackupFact {
                path: "/kept".into(),
                left: Left::LineLost,
            },
        ],
        running: Running {
            app: Seen::Ours,
            helpers: Seen::Ours,
        },
        volumes: Some(Seen::Unsure),
        entries: vec![
            (OsEntry::Watcher, EntrySeen::Ours),
            (OsEntry::Login, EntrySeen::Ours),
            (OsEntry::Menu, EntrySeen::Ours),
        ],
        permissions: Some(Permissions::Ours),
        leftovers: Some(vec![Leftover {
            path: "/l".into(),
            fate: Fate::Trash,
        }]),
        program: Some(Program {
            path: "/p".into(),
            end: End::Trash,
        }),
    }
}

fn works(plan: &Plan) -> Vec<Work> {
    plan.steps.iter().map(|step| step.work).collect()
}

#[test]
fn after_a_removal_the_plan_has_every_agent_then_the_start_at_login_and_nothing_else() {
    let plan = plan_after_removal(&everything());
    let mut wanted: Vec<Work> = AGENTS.iter().map(|known| Work::Agent(known.id)).collect();
    wanted.push(Work::OsEntry(OsEntry::Login));
    assert_eq!(works(&plan), wanted);

    let items: Vec<_> = plan.steps.iter().flat_map(|step| &step.items).collect();
    let mut expected = Vec::new();
    for known in &AGENTS {
        if known.id == AgentId::ClaudeCode {
            expected.push((Item::Bridge(known.id), Expect::Remove));
        }
        expected.push((Item::Entry(known.id), Expect::Remove));
    }
    expected.push((Item::OsEntry(OsEntry::Login), Expect::Remove));
    assert_eq!(items, expected.iter().collect::<Vec<_>>());
    assert_eq!(plan.kept, []);
    assert_eq!(
        plan.notes,
        [(Item::Bridge(AgentId::ClaudeCode), Note::LineBack)]
    );
}

#[test]
fn its_steps_are_those_of_the_whole_uninstall_in_the_same_order() {
    let facts = everything();
    let whole = plan(&facts, Scope::Everything);
    let shared = |work: &Work| matches!(work, Work::Agent(_) | Work::OsEntry(OsEntry::Login));
    let of_whole = whole.steps.into_iter().filter(|step| shared(&step.work));
    let of_whole: Vec<_> = of_whole.collect();
    assert_eq!(plan_after_removal(&facts).steps, of_whole);
}

#[test]
fn a_start_at_login_that_stays_is_named_with_its_reason_and_looked_at_again() {
    let of = |seen| {
        plan_after_removal(&Facts {
            entries: vec![
                (OsEntry::Watcher, EntrySeen::Kept(KeptFor::NotUnderstood)),
                (OsEntry::Login, seen),
                (OsEntry::Menu, EntrySeen::Kept(KeptFor::NotUnderstood)),
            ],
            ..Facts::default()
        })
    };
    let login = Item::OsEntry(OsEntry::Login);
    for (seen, expect) in [
        (EntrySeen::Ours, Expect::Remove),
        (EntrySeen::Nothing, Expect::NothingThere),
        (EntrySeen::Unsure, Expect::Unsure),
    ] {
        let plan = of(seen);
        assert_eq!(plan.steps[0].items, [(login.clone(), expect)]);
        assert_eq!(plan.kept, []);
    }
    let kept = of(EntrySeen::Kept(KeptFor::OtherProgram("/o".into())));
    assert_eq!(works(&kept), [Work::OsEntry(OsEntry::Login)]);
    assert_eq!(kept.steps[0].items, []);
    let reason = Keep::Entry(KeptFor::OtherProgram("/o".into()));
    assert_eq!(kept.kept, [(login, reason)]);
}

#[test]
fn each_step_that_fails_stops_no_other() {
    let plan = plan_after_removal(&everything());
    for failed in 0..plan.steps.len() {
        let mut fake = Fake::new(Some(failed), Outcome::Removed(Vec::new()));
        let results = results_of(&plan, &mut fake);
        assert_eq!(results.len(), plan.steps.len(), "step {failed} failed");
        for (at, ((item, outcome), step)) in results.iter().zip(&plan.steps).enumerate() {
            assert_eq!(item, &step.items.last().unwrap().0);
            assert_eq!(*outcome == failure(), at == failed, "{item}");
        }
        assert_eq!(fake.earlier_failure, None, "the program has no step");
    }
}
