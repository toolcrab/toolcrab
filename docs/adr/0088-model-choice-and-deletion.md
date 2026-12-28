# 0088. Choosing, downloading and deleting models under concurrency

- Status: Accepted
- Date: 2026-12-28

## Context

A model can be chosen, downloaded, loaded and deleted from several threads. The deletion of the
text model waits for an answer that runs, which can take long. In that time a download can start,
or the service can stop and start again with a new holder. The libraries below help little: a
blocked network call does not see a cancel, and llama.cpp reports every failed load as "null
result".

## Decision

Where the deletion waits:

- `TextFeature::handle` runs on the main thread, so it deletes on a thread of its own. The answer
  is `deleting: true`, and a failure shows in the status.
- `DictationHandle::text_model_delete` deletes on the caller's thread, not on the dictation
  controller, which the wait would freeze. It then asks the controller to look at the file again
  and ignores that answer: a controller that just shut down does not undo the deletion.

What the text service checks:

- `TextService::delete` looks for a download and removes the file under one state lock, so that no
  download starts in between.
- After the wait it compares the holder with the one it started with. Another holder may have the
  model loaded, so its file stays.
- `TextService::configure` calls the holder outside the state lock, so two calls may reach it in
  either order. Each choice has a number, and whoever gave an older choice gives the latest one
  after it.
- `TextService::start` may configure the holder during the start because nothing is loaded yet, so
  the call reaches no subscriber.

Failures:

- The dictation reads its speech model's state again after a failed deletion too: it may have
  removed the file before its `.part`.
- An error that arrives after a cancel counts as a stopped download, not as a failure. A read or a
  connect that hangs ends with its own error later.
- `Llama::load` opens the file itself first, to tell a missing or unreadable file from a failed
  load.

## Consequences

- A caller of `text.model_delete` must read the status to learn the result.
- No new call that waits for an answer may run on the main thread or on the dictation controller.
- If `TextService::start` ever configures a holder with a loaded model, subscribers run inside the
  start.

## Code

- `crates/toolcrab_text/src/lib.rs`: `TextFeature::handle`.
- `crates/toolcrab_text_service/src/service.rs`: `TextService::start`, `TextService::configure`,
  `TextService::delete`.
- `crates/toolcrab_dictation_service/src/lib.rs`: `DictationHandle::text_model_delete`,
  `Controller::call` (`Call::ModelDelete`).
- `crates/toolcrab_fetch/src/set.rs`: `Downloads::finished`.
- `crates/toolcrab_llm/src/llama.rs`: `Llama::load`.
