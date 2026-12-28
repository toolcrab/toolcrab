# 0046. An agent gets the app list without the order of use

- Status: Accepted
- Date: 2026-12-28

## Context

`launcher.list` is open to agents. How often the user opens each app is private, and
[ARCHITECTURE.md, section 5](../../ARCHITECTURE.md#5-command-flow) says that an agent does not get
the counts. The order of the list tells the same thing in another way, as the most used apps come
first.

## Decision

For an agent `LauncherFeature::list` leaves out the `used` counts and also ranks the apps with an
empty usage. Neither the numbers nor the order comes from what the user opens.

## Consequences

- An agent and the user can get the same apps in a different order for the same query.
- `limit` cuts the list after that ranking, so an agent's short list is not the most used apps.
- Any new field or order made from the usage needs the same check of the caller.

## Code

- `toolcrab_launcher/src/lib.rs`: `LauncherFeature::list`.
