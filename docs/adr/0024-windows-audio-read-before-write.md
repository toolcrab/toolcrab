# 0024. Windows audio sessions are read again before a decision about them

- Status: Accepted
- Date: 2026-12-28

## Context

Windows remembers an app's session volumes and its output device, so what Toolcrab changes it must
give back. The ledger and the rules for giving back are in "The Windows ledger" in
[ARCHITECTURE.md](../../ARCHITECTURE.md#gotchas-worth-knowing). Meanwhile sessions open and expire
and the user moves the Windows mixer, and the notification of that may still wait in the queue
while the worker is busy.

## Decision

**Reading**

- `GetSessionEnumerator` is called after `RegisterSessionNotification` also for its side effect:
  the list starts the notifications of new sessions.
- After a capture started, `State::apply` takes the apps' own volumes a second time, because the
  user may have moved the Windows mixer during the start.
- A forced pass plans a running boost again, because its sessions or processes may have changed. It
  stops the boost when the plan differs.
- `State::end` calls `rebase` before it gives volumes back, because a change in the Windows mixer
  may not be handled yet.
- When a new tap moved its apps to another device, `State::start_hold` reads the sessions again,
  so the boost starts from where the apps play after the move.
- Before `State::judge_route` says that an app stayed on another device, it refreshes and judges
  again, because the sessions on the chosen device may not be read yet.

**Giving back**

- The worker starts at app launch when an earlier run left a ledger. This happens on a thread of
  its own, because COM and the device list take a moment to start.
- `State::give_back_left_over` writes a volume even when the session already reads the same one:
  the value Windows was last given may be a lowered one.
- `State::end` reads the sessions before it writes. A session that expired unnoticed is owed its
  volume, and a write to one that is still open has to make up for it.
- `State::end` reads them again after the writes, because another session of the app may have
  opened since the last look.
- `State::route` saves an app's former device to the ledger before it changes it, so a crash in
  between leaves it for the next start.

## Consequences

- Several reads look redundant. Removing one brings back a lost mixer change, an app left lowered
  or a false message about its device.
- Skipping writes of equal values is safe only where the ledger owes nothing.
- Each extra read costs COM calls on the audio worker.

## Code

Paths are under `crates/toolcrab_platform/src/`.

- `windows/audio.rs`: `give_back_at_start`, `State::read_sessions`, `State::apply`,
  `State::take_own`, `State::rebase`, `State::start_hold`, `State::end`,
  `State::give_back_left_over`, `State::give_back_never_held`, `State::route`,
  `State::judge_route`.
