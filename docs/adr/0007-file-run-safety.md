# 0007. What counts as an item that runs when opened

- Status: Accepted
- Date: 2026-12-28

## Context

Toolcrab decides whether opening an item could run a program; such an item is better shown in its
folder than opened. A cloud-only item must be judged without a download.

## Decision

- On macOS, only a folder with an extension or the Finder's bundle flag can be an application. A
  cloud-only folder is judged by these two alone, never by what is inside, except the document
  packages (`DOCUMENT_PACKAGES`), which do not count as running.
- `DOCUMENTS` lists types whose Unix execute bit is ignored. Source code belongs there only if no
  supported OS runs it when it is opened. Scripts such as shell or Python files stay out.
- On Windows, trailing dots and spaces are cut before the extension is read. Win32 drops them, so
  `a.exe. ` opens `a.exe`.

## Consequences

- Adding a type to `DOCUMENTS` needs a check on all three systems, not only on the one at hand.
- A new Windows name rule must work on the name as Win32 opens it, not as it is spelled.

## Code

Paths are under `crates/toolcrab_platform/src/`.

- `macos/item_runs.rs`: `item_runs`.
- `file_runs.rs`: `DOCUMENTS`, `windows_file_runs`.
