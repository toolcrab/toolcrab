# 0026. Windows shell calls run on their own short-lived thread

- Status: Accepted
- Date: 2026-12-28

## Context

Opening a link, a file or an app goes through the Windows shell. Shell calls pump window
messages. On the UI thread that re-enters GPUI's window procedure while it is borrowed, and a
panic there aborts the app.

## Decision

- Every shell call runs on a new thread with its own single-threaded COM apartment
  (`on_shell_thread_within`), and the caller waits for a limited time only.
- `shell_open` passes `SEE_MASK_NOASYNC`, because the thread exits right after the call.
- It also passes `SEE_MASK_FLAG_NO_UI`, so a missing handler fails fast instead of opening a
  dialog that would block the thread.
- A packaged app is started by another process, which may bring it to the front only if allowed.
  So `activate` calls `CoAllowSetForegroundWindow` first. Its result is ignored: the app still
  starts when the permission is refused.

## Consequences

- A call that outlasts the wait goes on in the background, and the caller learns no result.
- A new shell call must use this thread too, never the UI thread.
- Without its own dialogs the shell reports nothing to the user: Toolcrab has to show the error.

## Code

Paths are under `crates/toolcrab_platform/src/`.

- `windows.rs`: `on_shell_thread_within`, `shell_open`.
- `windows/app_list.rs`: `activate`.
