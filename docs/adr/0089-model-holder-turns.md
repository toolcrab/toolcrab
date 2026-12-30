# 0089. A model holder never loses a wake-up or an unload

- Status: Accepted
- Date: 2026-12-28

## Context

`toolcrab_engine_kit::Holder` keeps one model, lets one use run at a time and unloads the model
when it is idle; several holders share a memory `Budget` ([ARCHITECTURE.md, section
8](../../ARCHITECTURE.md#8-dictation-speech-and-text-models), "Models in memory"). The model's
slot (the turn) and the holder's state (`inner`) have separate locks, so a change can fall between
the two.

## Decision

Turn:

- `take_use_turn` reads the `released` counter before it tries to take the turn, and sleeps only
  when the counter is unchanged. A give-back after the read is not missed.
- `give_back` drops the turn while it holds `inner`. A `configure` that found the turn taken has
  then already changed `inner`, and the give-back sees it.
- `Hold::drop` takes the turn and gives it back at once, which unloads a model that must go. When
  someone else has the turn, their give-back unloads it. `configure` relies on the same rule.

Memory:

- `Holder::drop` frees the model before its bytes leave the ledger, so that no other load overlaps
  it.
- `Budget::admit` counts the bytes of a holder that is being dropped as held. They leave once its
  model is gone.

End of a worker:

- The dictation worker unloads its model with `holder.without` and not by dropping the holder. The
  holder's unloading thread may keep the last `Arc` for a moment.

## Consequences

- The order of these steps is the protocol. Moving a read of `released` or the drop of the turn
  brings back a lost wake-up or an unload that never comes, and only under a race.
- A load can be refused while another model is still being freed.

## Code

- `crates/toolcrab_engine_kit/src/hold.rs`: `Holder::take_use_turn`, `Holder::give_back`,
  `Hold::drop`, `Holder::drop`.
- `crates/toolcrab_engine_kit/src/budget.rs`: `Budget::admit`.
- `crates/toolcrab_dictation_service/src/worker.rs`: `run`.
