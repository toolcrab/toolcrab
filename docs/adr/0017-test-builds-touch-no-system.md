# 0017. A Windows test build does not touch the developer's system

- Status: Accepted
- Date: 2026-12-28

## Context

Tests run on a real desktop. Platform code could read the developer's clipboard, change the volume
of running apps or write login items.

## Decision

A Windows test build reports functions as absent, for example:

- watching the clipboard (`PasteboardWatch`), naming the app of a copy (`SourceApp`) and reading
  other apps' selections (`SelectionCopy`);
- keeping the computer awake (`KeepAwake`) and hooking the input for a colour pick (`ColorPick`);
- opening the GPU's PDH query (`GpuSample`) and writing the login items (`LaunchAtLogin`);
- pressing a media key (`MediaKeys`) and talking to the media sessions (`PerAppPlayback`);
- reaching the sound system (`PerAppVolume` and both device choices).

The `offered` array of the test is the full answer.

Processes are offered, but only read: the one test that stops a process stops a child it started.
`CaptureHiding` follows the Windows build.

## Consequences

- A normal test run on Windows says nothing about whether these functions work.
- A new Windows function that reads or changes the user's system must be absent in a test build
  too. The test names what is offered and fails for anything else.

## Code

Paths are under `crates/toolcrab_platform/src/`.

- `capabilities.rs`: `probe` and the test
  `windows_test_build_offers_its_functions_but_no_watch_awake_gpu_login_or_media`.
