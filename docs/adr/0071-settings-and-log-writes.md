# 0071. When settings and log files are written, and when a setting applies

- Status: Accepted
- Date: 2026-12-28

## Context

`config.toml` is edited by the app and by hand. A save writes the whole file, so text the app could
not read would be lost. The copies of a broken file and the migrations are in
[ARCHITECTURE.md, section 10](../../ARCHITECTURE.md#10-configuration-and-data). A setting also has to
take effect at once, and a test demands a live apply for each one.

## Decision

**Writing**

- A config file with values that do not fit is copied aside at start. The next save writes the file
  again without the hand-written text.
- When only the record of offered defaults changed at start, nothing is written. That record goes
  with the next save.
- The popover's last section is saved when the popover goes, not on every switch, so a switch does
  no file work.
- The app log is renamed to its old name when it is full, and a failed rename is ignored: another
  process holding the file may refuse it. The line then goes on the old file, past the cap.

**Applying.** `settings_commands::live` returns a function that does nothing for settings that need
no apply of their own:

- `settings::update` applies a new theme, and every window is redrawn after a change, which applies
  the hiding from screen capture and the tab order.
- The popover's quick items and section, the island's copy and volume notices and the agents'
  settings are read when they are needed: when the popover opens, at each notice, at each request,
  or when an MCP server starts.

## Consequences

- An app that ends without closing the popover may forget the last section.
- The log can grow past 1 MB while another process holds it.
- When one of the settings read on demand gets cached, its entry in `live` must get a real apply.

## Code

- `toolcrab/src/settings.rs`: `init`, `commit`.
- `toolcrab/src/settings_commands.rs`: `live`.
- `toolcrab/src/popover.rs`: `Popover::new`.
- `toolcrab/src/app_log.rs`: `write_line`.
