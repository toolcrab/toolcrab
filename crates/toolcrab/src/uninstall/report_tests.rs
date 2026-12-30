use std::cell::RefCell;
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;

use toolcrab_platform::{EntryRemoval, PermissionsReset};
use toolcrab_update::install::{Install, MacApp};

use super::entry_tests::Computer;
use super::plan::{Item, Work};
use super::plan_tests::{Fake, full_plan};
use super::run::Outcome;
use super::*;
use crate::agents::Os;
use crate::agents::tests::unix_home;

const APP: &str = "/Applications/Toolcrab.app";
const IN_APP: &str = "/Applications/Toolcrab.app/Contents/MacOS/toolcrab";

/// What reached the user: the stream and the text of each flush, in order.
type Seen = RefCell<Vec<(&'static str, String)>>;

/// A stream that shows nothing before a flush, as stdout to a pipe may do.
struct Stream<'a> {
    name: &'static str,
    held: Vec<u8>,
    seen: &'a Seen,
}

impl<'a> Stream<'a> {
    fn new(name: &'static str, seen: &'a Seen) -> Self {
        let held = Vec::new();
        Stream { name, held, seen }
    }
}

impl Write for Stream<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.held.extend(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        let text = String::from_utf8(std::mem::take(&mut self.held)).unwrap();
        self.seen.borrow_mut().push((self.name, text));
        Ok(())
    }
}

/// The exit code of `run`, `None` when it never returned, then what was flushed to its first stream,
/// and all that it wrote to its second.
fn watched(
    run: impl FnOnce(&mut dyn Write, &mut dyn Write) -> i32,
) -> (Option<i32>, Vec<String>, String) {
    let seen = Seen::default();
    let mut err = Vec::new();
    let mut out = Stream::new("out", &seen);
    let exit = catch_unwind(AssertUnwindSafe(|| run(&mut out, &mut err))).ok();
    let flushed = seen.take().into_iter().map(|(_, text)| text).collect();
    (exit, flushed, String::from_utf8(err).unwrap())
}

#[test]
fn a_step_that_never_returns_leaves_the_line_of_every_earlier_step() {
    let plan = full_plan();
    let gone = || Outcome::Removed(Vec::new());
    let (exit, all, _) =
        watched(|out, err| reported(&plan, &mut Fake::new(None, gone()), out, err));
    assert_eq!(exit, Some(EXIT_OK));
    assert_eq!(all.len(), plan.steps.len());
    for (line, step) in all.iter().zip(&plan.steps) {
        let start = format!("{}: ", step.items[0].0);
        assert!(line.starts_with(&start), "{line}");
        assert_eq!(line.find('\n'), Some(line.len() - 1), "one line: {line}");
    }
    for (at, step) in plan.steps.iter().enumerate() {
        let mut fake = Fake::new(None, gone());
        fake.ends = Some(at);
        let (exit, lines, err) = watched(|out, err| reported(&plan, &mut fake, out, err));
        assert_eq!((exit, err.as_str()), (None, ""), "{:?}", step.work);
        assert_eq!(lines, all[..at], "{:?}", step.work);
    }
}

#[test]
fn a_failure_is_out_before_a_later_step_that_never_returns() {
    let plan = full_plan();
    let last = plan.steps.len() - 1;
    let mut fake = Fake::new(Some(0), Outcome::NothingThere);
    fake.ends = Some(last);
    let (exit, lines, err) = watched(|out, err| reported(&plan, &mut fake, out, err));
    assert_eq!((exit, err.as_str()), (None, ""));
    assert_eq!(lines.len(), last);
    assert!(lines[0].ends_with(": failed: Boom. Do it.\n"), "{lines:?}");
}

#[test]
fn after_a_failed_quit_the_other_lines_come_in_the_order_of_the_plan_and_then_the_summary() {
    let plan = full_plan();
    let quit = plan.steps.iter().position(|step| step.work == Work::Quit);
    let quit = quit.unwrap();
    let mut fake = Fake::new(Some(quit), Outcome::Removed(Vec::new()));
    let seen = Seen::default();
    let (mut out, mut err) = (Stream::new("out", &seen), Stream::new("err", &seen));
    assert_eq!(
        reported(&plan, &mut fake, &mut out, &mut err),
        EXIT_COMMAND_ERROR
    );
    err.flush().unwrap();
    let mut seen = seen.take();
    let (stream, summary) = seen.pop().unwrap();
    assert_eq!(stream, "err");
    let items = plan.steps.iter().flat_map(|step| &step.items);
    let told: Vec<&Item> = items
        .map(|(item, _)| item)
        .filter(|item| **item != Item::Helpers)
        .collect();
    let app = told.iter().position(|item| **item == Item::App).unwrap();
    assert_eq!(seen.len(), told.len());
    for (at, ((stream, line), item)) in seen.iter().zip(&told).enumerate() {
        assert_eq!(*stream, "out");
        assert!(line.starts_with(&format!("{item}: ")), "{line}");
        let stays = line.ends_with(": Toolcrab is still running\n");
        assert_eq!(stays, at > app, "{line}");
    }
    let to_read: String = seen[app..].iter().map(|(_, line)| line.as_str()).collect();
    assert_eq!(summary, to_read);
}

/// The names of the items in `lines`.
fn names<'a>(lines: impl IntoIterator<Item = &'a str>) -> Vec<&'a str> {
    let name = |line: &'a str| line.split_once(": ").unwrap().0;
    lines.into_iter().map(name).collect()
}

#[test]
fn a_mac_app_that_never_returns_from_its_risky_steps_has_told_the_rest_as_previewed() {
    let system = unix_home().path(APP).program(IN_APP);
    let computer = || Computer {
        install: Install::MacApp(MacApp {
            bundle: APP.into(),
            in_place: true,
        }),
        reset: || PermissionsReset::Done,
        ..Computer::new(Some(None), || EntryRemoval::NothingThere)
    };
    let told = |outside: &Computer| {
        let mut real = Real {
            os: Os::Mac,
            system: &system,
            detections: &[],
            cli: Path::new(IN_APP),
            saved: Path::new("/data/saved.json"),
            outside,
        };
        let mut preview = Vec::new();
        dry_run(Scope::Everything, &real, &mut preview);
        let run = watched(|out, err| remove(Scope::Everything, &mut real, out, err));
        (String::from_utf8(preview).unwrap(), run)
    };
    let (preview, (exit, all, err)) = told(&computer());
    assert_eq!((exit, err.as_str()), (Some(EXIT_OK), ""));
    let all_names = names(all.iter().map(String::as_str));
    assert_eq!(all_names, names(preview.lines().skip(1)));
    let at = |start: &str| all.iter().position(|line| line.starts_with(start)).unwrap();
    let (permissions, program) = (at("macOS permissions: "), at("Program "));
    assert!(permissions > 0);
    assert_eq!(program, all.len() - 1);

    let in_reset = Computer {
        reset: || panic!("the process ends here"),
        ..computer()
    };
    let in_trash = Computer {
        trash_ends: true,
        ..computer()
    };
    for (outside, ends) in [(in_reset, permissions), (in_trash, program)] {
        let (_, (exit, lines, err)) = told(&outside);
        assert_eq!((exit, err.as_str()), (None, ""));
        assert_eq!(lines, all[..ends]);
    }
}
