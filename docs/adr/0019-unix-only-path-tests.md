# 0019. Tests with literal XDG paths run on Unix only

- Status: Accepted
- Date: 2026-12-28

## Context

The Linux path rules are plain Rust and are built and tested on every OS
([platform layer](../../ARCHITECTURE.md#7-platform-layer)). XDG and Linux paths are Unix paths:
only there is `/…` absolute and are parts joined with `/`. On Windows the same literals mean
something else to `Path`.

## Decision

A test that checks literal XDG or Linux paths carries `#[cfg(unix)]`. The code under test stays
shared and is still compiled on Windows.

## Consequences

- These rules are not tested on Windows. They have no use there.
- A failure of such a test on Windows is fixed with the attribute, not by changing the path code.
- Tests that need no absolute path stay without the attribute.

## Code

Paths are under `crates/toolcrab_platform/src/`.

- `dirs.rs`: `xdg_uses_the_set_folders_each_with_its_own_app_folder`,
  `xdg_falls_back_to_the_home_defaults_and_ignores_relative_or_empty_values`.
- `linux/apps.rs`: `data_dirs_put_the_home_first_and_skip_relative_and_repeated_ones`.
- `linux/desktop_entry.rs`:
  `the_data_home_is_xdg_data_home_only_when_it_is_an_absolute_path`.
- `linux/icon_theme.rs`: `data_dirs_with_trailing_slashes_give_each_icon_folder_once`,
  `an_icon_value_is_a_path_or_a_name_with_its_ending_dropped`.
- `linux/login_item.rs`: `the_config_home_defaults_to_dot_config_in_home`.
- `linux/thumbnail_cache.rs`: `the_uri_is_escaped_as_glib_escapes_a_path`,
  `the_cache_root_follows_xdg_and_ignores_relative_values`.
