# 0073. Tests give the same result on every system

- Status: Accepted
- Date: 2026-12-28

## Context

UI tests run on GPUI's test platform. Its scheduler allows one thread and its windows have no native
handle. Tests do not run on the main thread, where macOS wants some of its watches. Golden files
([ARCHITECTURE.md, section 11](../../ARCHITECTURE.md#11-testing)) are compared on every OS.

## Decision

- **Golden files agree on every system and build.** Under `cfg!(test)` the About page is that of an
  install that updates itself, and the island page lists all hover keys, not only those that work on
  this system.
- **No worker thread in the pill's tests.** The test drives the worker's steps itself, because the
  test scheduler allows one thread.
- **A panel cannot be placed in a test.** The test platform's windows have no native handle. The test
  of a popup that fails to show relies on this.
- **A failed watch is accepted.** The backdrop test runs off the main thread, so the watch of the
  display needs may fail there on macOS. The test checks that the failure is told.

## Consequences

- The golden files do not show what a given system really offers: the filtered hover keys and the
  other forms of the About page need tests of their own.
- If GPUI's test windows get native handles, the popup's failure test needs another way to fail.

## Code

- `toolcrab/src/settings_window.rs`: `pages`.
- `toolcrab/src/settings_window/app_pages.rs`: `island_groups`.
- `toolcrab/src/pill.rs`: `tests::platform`.
- `toolcrab_ui/src/panel.rs`: test
  `a_show_that_cannot_place_the_popup_leaves_no_window_logs_once_and_claims_nothing`.
- `toolcrab/src/backdrop.rs`: test
  `the_start_reads_the_system_and_tells_of_a_watch_that_failed`.
