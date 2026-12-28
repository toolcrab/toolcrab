# 0004. Platform calls bring their own autorelease pool or COM apartment

- Status: Accepted
- Date: 2026-12-28

## Context

Platform functions are called from background threads. Such a thread has no autorelease pool on
macOS and may have any COM apartment, or none, on Windows. The caller should not need to know.

## Decision

- **macOS:** a function that uses AppKit or Quick Look off the main thread wraps its work in
  `autoreleasepool`. A thread without its own pool would leak the autoreleased objects, and the
  caller's thread may live long.
- **Windows:** `Com::init` asks for a multithreaded apartment. When the thread is in a
  single-threaded one already (a UI thread), it goes on in that one, which WIC serves too, and
  does not call `CoUninitialize`.

## Consequences

- Each new pasteboard or thumbnail function needs its own pool; a missing one leaks silently.
- `Com` is shared by WIC, Core Audio and UI Automation. A caller that needs a certain apartment
  must not rely on it, because it keeps a single-threaded one that is already there.

## Code

Paths are under `crates/toolcrab_platform/src/`.

- `macos/pasteboard.rs`: `MacPasteboard`, `MacPasteboard::change_count`.
- `macos/thumbnail.rs`: `file_thumbnail`.
- `windows/imaging.rs`: `Com::init`.
