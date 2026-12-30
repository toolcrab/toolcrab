# 0010. D-Bus and desktop portals: order of calls and lifetime of sessions

- Status: Accepted
- Date: 2026-12-28

## Context

On Linux the hotkeys, the paste, keeping awake and the tray go through D-Bus services. A signal
sent before the listener's match rule is in place is lost. The portals keep state about the app:
its id, its permission and its shortcuts.

## Decision

**Subscribe first, ask second**

- `by_portal` watches for the portal's Response before it calls Inhibit, as the portal sends it (0
  when granted) right after the call.
- `await_watcher` subscribes to the name of the tray watcher before it looks for it again, so a
  watcher that started since the probe is not missed.

**App id**

- Registering the app's id must be the first portal call of a connection. The registry refuses a
  connection that the portal already knows. This holds for the hotkeys' connection and for the
  paste's.

**Sessions**

- A paste without a stored token fails at once. The portal would ask the user, and a paste never
  shows its dialog; only the grant job does.
- With no hotkeys to register, the portal is not called at all. Binding no ids would wipe the keys
  that the desktop keeps for the app.
- `serve_session` closes its session when the hotkeys handle is dropped, and closes the old one
  before it binds again. After `Lost` or `Stale` the session is closed already, or unknown to the
  portal that is there now.
- `listen` uses one match rule by path namespace and well-known sender. The namespace also covers
  the session objects, whose `Closed` the portal sends. The bus checks the sender's present owner
  at each signal, so the rule holds after a portal restart.

## Consequences

- A new portal function needs its own registration first when it opens its own connection.
- Any probe on such a connection before the registration breaks the app id.
- A user who never granted the paste gets an error from the first paste, not a dialog.

## Code

Paths are under `crates/toolcrab_platform/src/`.

- `linux/awake.rs`: `bus::by_portal`.
- `linux/tray.rs`: `await_watcher`.
- `linux/paste.rs`: `run`, `connect`.
- `linux/portal.rs`: `register_hotkeys`, `serve_session`, `connect`, `listen`.
