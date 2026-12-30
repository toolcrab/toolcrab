# 0138. The uninstall quits the app before anything that the app holds

- Status: Accepted
- Date: 2026-12-29

## Context

A running Toolcrab writes its settings and data, holds its program file open on Windows and gives back the
volumes of other apps only at its own quit. Agents also keep `toolcrab mcp` servers running, and the
speech helper is a process of its own. While "Launch at login" is on, a running app writes a missing login
entry back within 2 seconds. The command line had no way to ask the app to quit, and an agent
must not get one.

## Decision

- **`toolcrab uninstall` takes everything, `--integrations-only` leaves the app running.** The quit is the
  step after the agents and the backups of [0137](0137-uninstall-one-plan-one-executor.md).
- **The app quits itself.** The command `app.quit` is only the user's (`user_only`) and runs the quit of the
  menu, so the order of [0072](0072-start-and-quit-order.md) holds. The app waits 200 ms before it quits,
  because the answer is written on another thread. The uninstall does not depend on that answer: without
  one it still waits for the socket.
- **The free socket is the sign that the app is gone**, because the app frees it last. The wait is the one
  of a start after an update (60 s), which waits for the same thing. An error answer ends it at once,
  except "unavailable", which an app gives that is already quitting.
- **A look at the socket sends a request of protocol version 0.** The server refuses it before any command
  runs. So a preview runs nothing in the app, asks the user nothing and gets its answer also from an app
  whose main thread is busy.
- **An app that stays stops this step.** Its helpers are left alone, and the outcome is a failure that
  tells the user to quit Toolcrab and run the uninstall again.
- **Then this program's other processes end.** They are chosen by program file: this program, or
  `toolcrab-tts` beside it, compared by the rule for the agents' entries. A process of a copy at another path
  and the uninstalling process never match.
  - The app's own process may live a moment longer than its socket. It gets 5 s to exit by itself.
  - Each process is asked to end, and after 3 s ended by force. On Windows a server has no window to close,
    so force follows at once.
- **Then other apps get back the volumes and output devices that Toolcrab changed.** The app does this
  as it quits. One ended by force or crashed before cannot, and once Toolcrab is gone nothing would.
  - The sign is the list the app keeps of its changes (`changed-streams.json` on Linux,
    `changed-sessions.json` on Windows), not the forced end. It is also there after an earlier crash, and
    after a clean quit when an app had closed while changed.
  - The uninstall runs the give-back of the app's start, not one of its own. It reaches apps with an open
    sound stream, also a silent one. The others are named, with what to do by hand. That is a success, and the
    program goes: an app is often closed for long, and a failure would end an ordinary uninstall with an
    error. The owner decided this on 2026-12-30.
  - While a process of the app may still run, nothing is given back: it would change the volumes again.
  - On Linux an app that seems to wait is looked at again after a second. Only then it shows whether
    the sound server gave its open stream the volume left behind.
  - macOS has no such step. The audio server drops a tap together with its process.
- **The entries in the system go after the quit: on macOS and Linux the removal watcher of
  [0139](0139-removal-watcher-asks-never-acts-alone.md), then the login entry, then on Linux the apps-menu entry with
  its icon.** When the app stays, no later step runs. Each of its items is reported as not removed because
  Toolcrab still runs, and the exit code is 1. A removal under a running app would report an entry as gone
  that is back a moment later. This is the only failure that stops every later step;
  any other one keeps only the program.
- **An entry goes only when it starts this program or one that is gone.** Copies of Toolcrab share these
  entries. One that starts another program is kept and named, and that is a success. One whose program
  cannot be told is kept with exit code 1, because it may be this copy's. The owner accepted this limit on
  2026-12-29.
  - On Linux an icon without its entry goes too, and the preview says so. The icon's name is the app id, so
    it is Toolcrab's.
  - The watcher follows the same rule with the program it watches. When it cannot be removed, the report names its
    job files and its folder, because a job name does not tell a person what to delete. The program stays then, as
    after any failed step: without it the watcher would ask about a removal that the user has just made.
  - A build that has no watcher, as a development build, has no such step and no line for it.
- **On macOS the permissions in Privacy & Security are reset after the entries**, and before the program goes,
  because `tccutil` finds an app only by its bundle. A new install then asks again, and the report says so.
  - macOS keeps them by bundle id, so another copy of the app has the same ones. When one is found, they are
    kept and the copy is named. That is a success. The step looks for copies again before it resets.
  - Copies are looked for in `/Applications` and `~/Applications`, among the user's processes, and in what
    the agents' config files and the login entry start. An app bundle counts when Toolcrab's program is in it,
    unless its bundle id is known to be another one, as a development build's is.
  - A program outside an app bundle has no permissions under the bundle id, so it has no such step.
  - A reset that fails does not stop the uninstall. The report points to System Settings, and the exit code
    is 1.
- **What updates left beside the app goes after the permissions, and before the program.** The names and the
  test for them are the update's own: `bundle::hidden`, `SHARED_HIDDEN_NAME` and `is_prepared`. This is for the
  app bundle on macOS and for an AppImage; no other copy replaces itself.
  - The old app at the hidden name of this app goes to the Trash, because it was an installed app. It goes only
    while an app is at its place, as [0119](0119-stranded-app-never-deleted.md) says. Else it is kept and named.
  - An app under the shared name of the releases up to 0.5.0 is always kept and named. It may be the only copy
    of another app in the folder, and the uninstall has not the proof that 0119 asks for.
  - A kept app gives exit code 1, because it may be this copy's.
  - Downloads and new apps that were never in place are deleted, as the start of the app does.
  - The step looks again before it removes. When a removal fails, it tries no second way. The report names the
    path, and the exit code is 1.
- **The program itself goes last.** The uninstall is that program, the permissions need its bundle, and an old app
  beside it goes only while the app is at its place. How this copy was installed is what the update knows
  (`this_install`). The bundle or the AppImage is found by the same function as what updates left beside it.
  - An app bundle on macOS goes to the Trash, because the user can take it back from there. An AppImage is
    deleted: there is no Trash call on Linux.
  - A `.deb` belongs to the package manager and needs an administrator. The report gives the command.
  - A development build, or a copy that was put there by hand, is kept and named. Toolcrab did not install it, and
    a build folder is not its to change.
  - Both are a success with a line to read, because nothing failed. A copy of the Windows installer has no line:
    its own uninstaller removes the files.
  - When the removal fails, it tries no second way. The report names the path, and the exit code is 1.
  - On macOS the links in the path that the program was started by are followed first. A `toolcrab` link in a `bin`
    folder then counts as the app it leads to, for the uninstall and for the update check. A path that cannot be
    followed is taken as it is.
- **The program stays when an earlier step of the run failed.** Its line says so and asks to run the uninstall again,
  and the exit code is 1. The line of the failed step tells the user what to do and often to run the uninstall again.
  A tool that removes itself after that leaves the person with advice they cannot follow.
  - The other steps still run, as [0137](0137-uninstall-one-plan-one-executor.md) says. Only the program waits.
  - This holds for every kind of install that has a line. For a `.deb` the command that removes the package is told
    only by a run without a failure, because it would take the tool away too.
  - A failure is a step that did not do its work while a second run can. A backup that stays because its file still
    names Toolcrab or cannot be read is one too.
  - What is kept because of whose it is or may be is no failure here, also when its exit code is 1: an entry that
    starts an unknown program, or a hidden app that may be the only copy. A second run would keep it again, so the
    program could never go.
  - A preview cannot know that a step will fail. It lists the removal, and says that a failure would keep the program.
- **Temp files that a crash left beside the agents' config files go in the step of the backups.** Toolcrab
  names its temp files `<name>.toolcrab-tmp` or `<name>.<pid>-<n>.toolcrab-tmp`. The name keeps the file beside
  its target, says whose it is, and does not end in the `.tmp` that other programs use.
  - The step looks beside each config file that Toolcrab edits, beside its backup, and beside the target when
    the file is a link. The name does not tell which copy of Toolcrab wrote it, so another copy's goes too.
  - Of the names of releases up to 0.5.0 only `<file>.toolcrab-backup.tmp` goes. `<file>.<pid>-<n>.tmp` can be
    another program's file, so it stays.
  - A folder that cannot be searched is named, and the exit code is 1.
- **From an AppImage the file decides, not the path.** Every run has its own mount, so a process counts when
  it runs inside the mount of the same AppImage file. The process that serves a mount has the AppImage
  itself as its program. It is left out, because one of them serves the uninstall.

## Options considered

- **End the app by a signal.** It lost because other apps would keep the volumes Toolcrab gave them.
- **Give the volumes back only after a forced end.** It lost because a crash before the uninstall leaves
  the same changes, and the list tells both.
- **Remove the entries before the quit.** It lost because the running app writes the login entry back.
- **Match processes by name.** It lost because it would end another copy's servers.
- **Use `app.quit` or the command list as the look.** The first cannot be used by a preview. The second
  waits for the main thread, and another copy of Toolcrab would ask its user about an unknown agent.
- **Reset the permissions also when another copy is found.** It lost because that copy would stop working
  until the user allows everything again.
- **Delete the app under the shared name while an app is at the place of this one.** It lost because that does not
  show whose it is: the stranded copy of a renamed app beside it has the same name.
- **Remove whatever file the program runs from.** It lost because that would delete a file of the package manager
  or a developer's build.
- **Remove the program also after a failure, and take "run this again" out of the lines.** It lost because some
  failures, such as volumes that could not be given back, are best repaired by a second run.

## Consequences

- A release app trusts only its own program file. Another copy of Toolcrab that holds the socket refuses
  the quit, and may ask its user about an unnamed agent. The report says that it is another copy.
  The owner accepted this limit on 2026-12-29.
- An app from before `app.quit` answers "unknown command". The user has to quit it.
- An app that is closed during the uninstall keeps the changed volume, because the system remembers it for
  the app's next start. The report names it, and the program is removed all the same. The list stays in
  Toolcrab's state folder, so a later install gives the volume back at a start while the app has a sound stream.
- On Linux the list cannot keep an app whose stream is gone and whose volume the user had set in
  Toolcrab. Only the first run names it.
- A copy of the app in another folder that nothing names is not found, and loses its permissions too.
- An agent that starts its server again at once can leave a process. The report names its process id.

## Code

- `crates/toolcrab/src/uninstall/quit.rs`: `app`, `helpers`, `look`, `look_at_volumes`, `volumes`,
  `processes`, `Outside`.
- `crates/toolcrab/src/uninstall/run.rs`: `run`, `Outcome::needs_another_run`, `Real::quit`, `Real::os_entry`,
  `Real::permissions`, `Real::leftovers`, `entry_outcome`.
- `crates/toolcrab/src/uninstall/plan.rs`: `OsEntry`, `Keep::NotReached`.
- `crates/toolcrab/src/uninstall/facts.rs`: `os_entries`.
- `crates/toolcrab/src/uninstall/copies.rs`: `permissions`, `Permissions`.
- `crates/toolcrab/src/uninstall/leftovers.rs`: `leftovers`, `Fate`.
- `crates/toolcrab/src/uninstall/program.rs`: `program`, `target`, `Program::after_a_failure`.
- `crates/toolcrab/src/update.rs`: `this_install`, `facts_of`.
- `crates/toolcrab_update/src/service/mod.rs`: `is_prepared`.
- `crates/toolcrab/src/agents/backups.rs`: `left_temps`.
- `crates/toolcrab_platform/src/owner_only.rs`: `TEMP_SUFFIX`.
- `crates/toolcrab_platform/src/os_entry.rs`: `kept_for`, `remove_own`.
- `crates/toolcrab/src/ui_commands.rs`: `APP_QUIT`.
- `crates/toolcrab/src/ipc.rs`: `after_the_answer`.
- `crates/toolcrab_platform/src/lib.rs`: `process_appimage`, `stop_process`, `app_volumes_left`,
  `give_back_app_volumes`, `reset_permissions`.
