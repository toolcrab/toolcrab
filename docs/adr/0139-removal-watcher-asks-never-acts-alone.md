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
- **Enter and Space on the new window do nothing.** The window opens by itself, often while the person types
  somewhere else, so a key meant for another app must not remove anything. The focus is on the window's
  content, where a screen reader starts to read. Tab goes to **Keep everything** first.
- **The watcher runs on its own thread, and GPUI starts with the first question.** GPUI needs the main thread. A
  normal login asks nothing, so it starts no GPUI and shows no Dock icon.
- **Without a display the window is not opened.** On Linux, GPUI would open one that nobody sees, and the watcher
  would wait for its answer until logout.
- **One last look before an end with nothing done.** It is a state of its own, because Linux does not report
  a removal during the run. A removal found there gets the full 30 seconds. After a question without an
  answer, the same removal does not start the wait again: that would ask in a circle.
- **From the answer until the result the window cannot be closed.** The clean-up goes on without it, and the
  person would not see what is left to do by hand. The watcher waits until the result is closed.
- **The watcher removes itself last,** after the clean-up reported its result. On macOS, taking the job out
  of launchd ends the process at once. The step is reached only by giving the `Permit` back.
- **Each step holds the only value that goes on from it.** A click that comes after the question closed has
  no `Question` to answer.
- **The app's identity is saved while the app exists:** a bookmark, the inode and the volume of the `.app`
  folder, at each start and after each update. Afterwards the system cannot make them any more.
- **The program's path is looked at first, then the bookmark, then the file id.** A path counts only when the
  file there has the saved inode, because a bookmark falls back to the old path when another app is there.
- **The volume is saved by mount point and UUID, not by device number.** A device number may change at a
  restart, and the old number may then name another volume. The UUID tells apart two disks with one name.
- **A Trash is never listed,** and no name in it is guessed: a launchd job may be refused there. macOS is asked
  whether the path that was found is in a Trash.
- **On Linux the Trash folders are listed.** The rule above is for macOS. Linux cannot give the path of an inode,
  and the user's own process may read its Trash. Looked at are the Trash in the data folder and those at the top
  of each mount of the app's file system: a move without a copy cannot end in any other. The file is known by its
  inode, so a Trash name such as `T.2.AppImage` does not matter. The records (`.trashinfo`) are used to find an
  app whose whole folder was thrown away.
- **On Linux a moved app is searched in two places:** the folder it was in, and three levels of folders under the
  home folder, hidden ones included. Links are not followed and other mounts are not entered, because a network
  disk that does not answer would block the watcher. The search is repeated at every look, so it must be short.
- **A folder in the home folder that cannot be read is passed over.** Otherwise one folder of another user there
  would mean that the question never comes. A Trash that cannot be read does make the fact unreadable.
- **On Linux the creation time is part of the identity.** ext4 gives the inode of a deleted file to the next new
  one. Without the time, a new download beside the deleted app would look like the moved app.
- **On Linux the volume is the mount in `mountinfo`,** or the folder below it where the device number changes: a
  btrfs subvolume has its own number without a mount of its own. The UUID is the name in `/dev/disk/by-uuid`.
- **Nothing in the removal folder is reported.** The identity file and the kept copy are both there.
- **What the clean-up covers.** It removes what the question names and nothing more: the MCP entries in the
  agents, the status line and hooks in Claude Code, and the start at login. It is a run of the uninstall of
  [0137](0137-uninstall-one-plan-one-executor.md) with a plan of its own, so there is no second copy of a removal
  rule. The steps for a program that is there are left out: the quit and the program itself. The user's data, the
  backups, the macOS permissions, the Linux menu entry and what updates left are not named in the question and stay.
  - The kept copy is the one that asks. An entry is the removed program's when it starts a program that does not
    exist. So the clean-up needs no saved path, and when a Toolcrab is installed again during it, the entries that
    start it stay.
  - The outcomes reach the window as data with the error itself, because the texts of the uninstall are English
    and for a terminal.
  - The kept copy and the job are no part of it. The watcher removes them afterwards.
- **The kept copy is named after its version** and never ends in `.app`. Its path is in the job file, so one
  comparison of the job file with the wanted text finds a new version, a moved app and changed arguments.
- **A copy is made under a name that is never started** and gets its real name by a rename, so a crash leaves
  no half-made copy in use. The old watcher works until the new copy is whole.
- **A job that launchd does not hold is renewed,** although its files are right. A renewal takes the old job out
  before it writes the new file, so a crash between the two shows as a job that is not held.
- **Removal from inside deletes the job file first.** If that fails, nothing else is removed, and the watcher
  can try again at the next login. If only the kept copy cannot be deleted, the job still goes: without its
  file it would not come back to try again.
- **From outside, a copy of Toolcrab removes only its own watcher.** There is one watcher for all copies of a
  user. It is the asking copy's when it watches that program, also through a link, or a program that is gone: the
  rule of the other entries that start Toolcrab. The watcher of another copy stays, and the system is not called.
- **Whose watcher it is comes from the saved identity, not from the job file.** The identity file has one format
  on every OS. The job files would need a reader for property lists and one for systemd units.
- **A watcher whose saved identity is missing or damaged may be removed by any copy.** All its facts are
  unreadable, so it can never ask. If another installed copy had it, that copy puts it back at its next start.
  The same holds for any part of a job that is left when all its files are gone: a job that launchd holds, or on
  Linux a unit that systemd still knows or runs and a link that `systemctl enable` made. A system that does not
  answer is an error, because "nothing there" would be a guess.
- **The look before a removal and the removal read the watcher with the same function,** the system included. So a
  preview names a watcher exactly when the removal would take one.
- **`toolcrab uninstall` removes the watcher as the first step after the quit,** by the order and the rules of
  [0138](0138-uninstall-quits-the-app-first.md). The clean-up after a removal never has that step: the watcher runs
  it, and would end itself in the middle.
- **A test build and a debug build never get the watcher's real places,** because there is one watcher for all copies
  of a user, and a test or a development run must not look at, run as or remove the one of the installed app.
- **A warning about the saved identity is logged once per process for each text.** The watcher looks again and
  again while it waits, and a damaged file would fill the log with one line.
- **On Linux two units make one job.** All job files must be as wanted, or both are written again. The path unit
  is deleted first: if the service cannot be deleted then, it is still the check at login.
- **On Linux the watcher never stops its own service.** That would end the process before its last steps. It
  stops the path unit, removes the links, reloads systemd and ends itself with the exit code 0: any other code
  leaves a `failed` entry.
- **`systemctl enable` makes the two links, Toolcrab deletes them itself.** `systemctl disable` fails when there
  is nothing to disable, with the same exit code as for a real failure, so a second try could not be told from
  a failure. It also needs a running systemd of the user.
- **On Linux the kept program is always named `toolcrab`,** so the name of an AppImage does not get into
  `ExecStart=`. The copy is synced to the disk before it gets its real name, because a power loss could
  otherwise leave an empty file that looks whole.
- **A path that a unit cannot hold is an error,** not a guess. systemd takes the watched path up to the end of the
  line without quotes, so a line break, a space at the end and a single backslash at the end are refused. It
  starts no program whose path has a quote, a backslash or a control character. A watched
  path with a space at the end never fired on the test system, and systemd gave no message.
- **Without a systemd of the user there is no watcher.** Its folder in the runtime folder shows that it runs.
- **An AppImage that lost its file while it runs is not watched.** Its program is then in a mount that goes away
  when the app ends, and that would look like a removal.
- **The autostart entry and the menu entry have `TryExec`,** the plain path of the program. A desktop then hides or
  skips them when the program is gone, also when the watcher could not ask. `TryExec` is a string and not a
  command line, so it has no quotes and `%` is not doubled.
- **On macOS the copy is made with `copyfile` and `COPYFILE_CLONE`.** It clones each file, and copies it when
  the app is on another volume than the data folder.

## Options considered

- **Clean up without a question.** It lost because no set of facts proves what the person wants: they may
  remove the app to install it again.
- **One state value and a table of events.** It lost because every pair that cannot happen, such as an
  answer without a question, would need a rule and a test. With a type per state it does not compile.
- **Take a fact that cannot be read as "not found".** It lost because a refused permission would then look
  like a removal.
- **Search for the app with Spotlight or Launch Services.** It lost because the first did not show a trashed
  app, and the second still showed it after it was deleted for good.
- **Search the whole home folder on Linux.** It lost because the time has no upper bound, and the search runs at
  every look.
- **Call `clonefile` on the bundle.** It lost because it fails between two volumes, and Apple's manual strongly
  discourages it for folders and names `copyfile` instead.

## Consequences

- The question comes at least 30 seconds after the removal.
- A removal between the last look and the end of the process is found at the next login.
- A reader of facts must tell "not there" from "cannot be read". A reader that always fails means that the
  question never comes.
- A saved identity that is missing, damaged or of another format gives only facts that cannot be read, so the
  question does not come. The next start of the app writes a new one.

## Code

- `crates/toolcrab_platform/src/removal_watch.rs`: `Facts`, `classify`, `Watching`, `LastLook`, `Question`,
  `Permit`, `Step`.
- `crates/toolcrab_platform/src/removal_watch/reader.rs`: `save`, `saved_program`, `read_facts`, `System`.
- `crates/toolcrab_platform/src/macos/removal_facts.rs`: `MacOs`.
- `crates/toolcrab_platform/src/linux/removal_facts.rs`: `Linux`, `parse_mounts`, `trash_folders`, `original_path`.
- `crates/toolcrab_platform/src/removal_watch/trigger.rs`: `install_or_renew`, `watched_program`, `remove_own`,
  `remove_from_outside`, `remove_from_inside`, `launch_agent`, `WatcherSystem`.
- `crates/toolcrab_platform/src/macos/removal_job.rs`: `Launchd`.
- `crates/toolcrab_platform/src/linux/removal_units.rs`: `Systemd`, `path_unit`, `service_unit`, `wanted_link`.
- `crates/toolcrab/src/removal_watcher.rs`: `Outside`, `run`.
- `crates/toolcrab/src/removal_watcher/this_system.rs`: `COMMAND`, `watch`, `places`.
- `crates/toolcrab/src/removal_watcher/upkeep.rs`: `parts`.
- `crates/toolcrab/src/removal_watcher/window.rs`: `OpenQuestion`, `with_windows`, `open_window`, `QuestionView`,
  `may_close`.
- `crates/toolcrab/src/removal_watcher/clean_up.rs`: `clean_up`.
- `crates/toolcrab/src/uninstall.rs`: `after_removal`.
- `crates/toolcrab/src/uninstall/plan.rs`: `plan_after_removal`.
- `crates/toolcrab_platform/src/linux/login_item.rs`: `render`.
- `crates/toolcrab_platform/src/linux/desktop_entry.rs`: `render`.
