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
- **The entries in the system go after the quit: the login entry, then on Linux the apps-menu entry with its
  icon.** When the app stays, no later step runs. Each of its items is reported as not removed because
  Toolcrab still runs, and the exit code is 1. A removal under a running app would report an entry as gone
  that is back a moment later. This is the only failure that stops later steps, unlike
  [0137](0137-uninstall-one-plan-one-executor.md) says for the others.
- **An entry goes only when it starts this program or one that is gone.** Copies of Toolcrab share these
  entries. One that starts another program is kept and named, and that is a success. One whose program
  cannot be told is kept with exit code 1, because it may be this copy's.
- **From an AppImage the file decides, not the path.** Every run has its own mount, so a process counts when
  it runs inside the mount of the same AppImage file. The process that serves a mount has the AppImage
  itself as its program. It is left out, because one of them serves the uninstall.

## Options considered

- **End the app by a signal.** It lost because other apps would keep the volumes Toolcrab gave them.
- **Remove the entries before the quit.** It lost because the running app writes the login entry back.
- **Match processes by name.** It lost because it would end another copy's servers.
- **Use `app.quit` or the command list as the look.** The first cannot be used by a preview. The second
  waits for the main thread, and another copy of Toolcrab would ask its user about an unknown agent.

## Consequences

- A release app trusts only its own program file. Another copy of Toolcrab that holds the socket refuses
  the quit, and may ask its user about an unnamed agent. The report says that it is another copy.
- An app from before `app.quit` answers "unknown command". The user has to quit it.
- An agent that starts its server again at once can leave a process. The report names its process id.

## Code

- `crates/toolcrab/src/uninstall/quit.rs`: `app`, `helpers`, `look`, `processes`, `Outside`.
- `crates/toolcrab/src/uninstall/run.rs`: `run`, `Real::quit`, `Real::os_entry`, `entry_outcome`.
- `crates/toolcrab/src/uninstall/plan.rs`: `OsEntry`.
- `crates/toolcrab/src/uninstall/facts.rs`: `os_entries`.
- `crates/toolcrab_platform/src/os_entry.rs`: `kept_for`, `remove_own`.
- `crates/toolcrab/src/ui_commands.rs`: `APP_QUIT`.
- `crates/toolcrab/src/ipc.rs`: `after_the_answer`.
- `crates/toolcrab_platform/src/lib.rs`: `process_appimage`, `stop_process`.
