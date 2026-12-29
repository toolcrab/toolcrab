# 0139. The removal watcher asks, and never acts alone

- Status: Accepted
- Date: 2026-12-29

## Context

People also remove Toolcrab without its Uninstall button: they drag the app to the Trash, use `rm` or
`apt remove`. Then its connections in the agents and its start at login stay behind, and no Toolcrab is
left to take them out.

The system can start a small kept copy of Toolcrab when the program goes away. Measurements on macOS 27 and
on Ubuntu (systemd 259) showed that this trigger works:

- **macOS:** a launchd job with `WatchPaths`. It must watch both the program file and the `.app` folder.
- **Linux:** a systemd user path unit with `PathChanged=`. Its service has
  `ConditionPathExists=!<program>` and `StartLimitIntervalSec=0`. The same service is in
  `graphical-session.target`, as the check at login. A removal while the service runs is not reported
  afterwards.

But a missing program is often not a removal. An update, a package upgrade and a move look the same for a
moment. A wrong clean-up would take away connections that the person still uses.

## Decision

The kept copy makes sure that the program is gone, asks in a window, and changes something only after a click.

- **The decision is pure.** Facts and time are passed in. Each OS only reads facts and does the steps.
- **A program that is there ends the run at once.** This is every normal login and every false trigger.
- **30 seconds without a break.** One look that does not find the program missing starts the count again.
- **What is not a removal:**
  - the program is back: an update, an upgrade or a reinstall;
  - the updater left its copy aside: that is a failed update;
  - the same file is at another path outside a Trash, or a Toolcrab is at a known install place: it was moved;
  - the volume of the program is not mounted;
  - a fact cannot be read: that proves nothing.

  In all these cases nothing is done, and the watcher stays for the next login.
- **Only a program in the Trash or gone leads to the question.** The facts are read again while it is open.
  When they show that this is not a removal, the question closes itself. A fact that cannot be read leaves it
  open, because the check after the click decides.
- **Remove is checked once more.** Clean-up needs a `Permit`. Its field is private, and only the click
  **Remove** together with new facts that still show a removal makes one.
- **Keep everything** cleans up nothing and removes the watcher. The app puts the watcher back if it is
  started again.
- **No window or no answer** changes nothing. The question comes again at the next login.
- **One last look before an end with nothing done.** It is a state of its own, because Linux does not report
  a removal during the run. A removal found there gets the full 30 seconds. After a question without an
  answer, the same removal does not start the wait again: that would ask in a circle.
- **The watcher removes itself last,** after the clean-up reported its result. On macOS, taking the job out
  of launchd ends the process at once. The step is reached only by giving the `Permit` back.
- **Each step holds the only value that goes on from it.** A click that comes after the question closed has
  no `Question` to answer.

## Options considered

- **Clean up without a question.** It lost because no set of facts proves what the person wants: they may
  remove the app to install it again.
- **One state value and a table of events.** It lost because every pair that cannot happen, such as an
  answer without a question, would need a rule and a test. With a type per state it does not compile.
- **Take a fact that cannot be read as "not found".** It lost because a refused permission would then look
  like a removal.

## Consequences

- The question comes at least 30 seconds after the removal.
- A removal between the last look and the end of the process is found at the next login.
- A reader of facts must tell "not there" from "cannot be read". A reader that always fails means that the
  question never comes.

## Code

- `crates/toolcrab_platform/src/removal_watch.rs`: `Facts`, `classify`, `Watching`, `LastLook`, `Question`,
  `Permit`, `Step`.
