# 0119. A stranded app is never deleted by a retry

- Status: Accepted
- Date: 2026-12-29

## Context

On macOS two things replace the installed app bundle: the update, and the move to Applications. Both
rename the installed app to a hidden name in the same folder, then rename the new one into its
place. When the second rename fails, the old app is renamed back. When that fails too, the app is
stranded: nothing is at its place, and the hidden bundle is the only copy that was installed there.

A leftover under the hidden name is normal after a good update. So code that starts a swap by
deleting the leftover would delete the only copy when the user tries again.

Releases up to 0.5.0 used one hidden name, `.toolcrab-update-old`, for every app. Two bundles in one
folder (`Toolcrab.app` and `Toolcrab Beta.app`) shared it, so the start of one deleted the stranded
copy of the other.

## Decision

**The hidden bundle is removed only when an app is at the target.** The rule and the swap are in
`toolcrab_update::bundle`; the update and the move both use them.

- When the app is stranded (`stranded_at`), a retry deletes nothing. It renames the new app into the
  empty place, which repairs the install. The hidden bundle stays (`put_in_place`).
- When that rename fails, the result is "stranded" again (`Failure::Stranded`,
  `MoveError::Stranded`), and nothing is removed.
- "Not replaced" means only that the installed app is as it was. A stranded app has an error of its
  own, whose text gives the hidden name, because the user can rename the app by hand.

**The hidden name belongs to its target**: `.toolcrab-old-` and the bundle's name without `.app`
(`hidden`). An app removes only its own. The name does not start with `.toolcrab-update-`, because a
release up to 0.5.0 deletes everything with that prefix in its folder at each start.

**A bundle under the shared name of the older releases** does not tell whose it is. It counts as
stranded for any target in the folder that is empty. It is removed only at the start that proves
that an app took its place (`Core::start`). All of these must hold:

- a saved update is pending, and this version is at least the one it installed;
- this process was started with `--after-update`, which the older release does only after its swap
  succeeded;
- the state file lacks `own_hidden_name`, so an older release did that swap.

The older release cleared the shared name just before its swap, so the bundle there is the one it
replaced. A move also starts the app with `--after-update`, but the copy that moves has settled any
pending update at its own start.

**Whether an app is stranded is read from the disk**, not from the last error (`update::stranded`).
The About page and the `update.status` command ask at each call. They look at the place of the
running app, and at `Toolcrab.app` in `/Applications` and `~/Applications`, because a move that
failed leaves the running copy where it was, for example in Downloads.

- `update.status` tells it in a field of its own, `stranded`, beside `error`. As an error code it
  would hide another error, such as `offline`, or be hidden by it.
- A last error that says "stranded" is about the running app. It is dropped once the disk says that
  this app is back (`update::current_error`), on the page and in the command.
- The notice says what repairs the app: another update for the running app, the move to Applications
  for another one, or a rename by hand for both.
- The notice about an app in an Applications folder has the button "Move to Applications", when
  that move fills the empty place (`move_app::repairs`). The answer "Not now" to the question at the
  start does not hide the button, and the button does not change the stored answer.
- The move goes first to a writable folder whose app is stranded (`move_app::plan`), so that it
  repairs that app.

## Options considered

- **Keep the worker's error as the only notice.** It lost because the next check clears it, while
  the app is still not at its place. It would also stay after the user has repaired the install by
  hand.
- **Give a bundle under the shared name to `Toolcrab.app`.** It lost because the older releases used
  the name for a renamed app too: `Toolcrab.app` would delete the only copy of `Toolcrab Beta.app`.
- **Remove it when the pending update is done, without the other two conditions.** It lost because
  the pending update is saved before the swap, and both apps share the state file. After a crash
  between the two renames, the other app could take the update for its own.

- **Ask again at the start while an app is stranded, whatever the answer was.** It lost because it
  breaks the promise of "Not now", and because the question at the start does not say that an app is
  out of its place. The About page does.

## Consequences

- After a repair by a retry the hidden bundle stays until the next start or the next swap.
- A bundle under the shared name stays on the disk when the proof is missing: after a repair of an
  app that an older release stranded, or when the updated app was first started by hand.
  The owner accepted this limit on 2026-12-29.
- New code that swaps or cleans a bundle must use the functions of `toolcrab_update::bundle`.
- The state costs a look at the disk each time the About page draws.

## Code

- `crates/toolcrab_update/src/bundle.rs`: `hidden`, `SHARED_HIDDEN_NAME`, `stranded_at`,
  `clear_leftover`, `put_in_place`, `swap`, `SwapError::Stranded`.
- `crates/toolcrab_update/src/service/mod.rs`: `Core::start`, `Core::replace_bundle`,
  `Failure::Stranded`.
- `crates/toolcrab_update/src/service/system.rs`: `Saved::own_hidden_name`.
- `crates/toolcrab/src/move_app.rs`: `carry_out`, `plan`, `repairs`,
  `applications_folders`, `MoveError::Stranded`.
- `crates/toolcrab/src/update.rs`: `stranded`, `current_error`, `status_json`.
