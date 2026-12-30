# 0131. Tests of a worker thread wait on its state, never for a fixed time

- Status: Accepted
- Date: 2026-12-29

## Context

The timer and the audio mixer each have a thread that acts by itself: the timer's waiter and the
audio controller. A test has to know when that thread has done its work, and often that it does
nothing more. A fixed sleep guesses both. On a slow machine it is too short, and the test fails or,
worse, passes before the thread did the wrong thing. On a fast one it only costs time.

## Decision

**Something must happen.** The test polls a condition with a deadline and panics with the name of
what it waited for (`wait_for`, `wait_until`). The short sleep between two looks is the only sleep.

**Something must not happen.** The test proves that the thread had its chance and left it:

- Timer: `settle` returns after a whole round of the waiter that began after the call and ended in a
  sleep. What the round did not do is not due. It leaves no wake pending: it looks under the lock
  first and wakes the waiter only when the round is not done yet. So what happens after a later
  change was caused by the wake of that change.
- Timer: how long the waiter sleeps is recorded by the wait itself. `Wake` wraps the `Condvar`, and
  each of its two waits notes in tests what it was called with (`last_wait`). A note made before the
  choice between the two would show the plan, not the sleep.
- Audio: `drained` returns when the controller has handled all that was queued.
  `nothing_scheduled` asserts that no write is due and that the controller would sleep until the next
  message (`next_wake` is `None`), so no retry or poll can come later.
- Where the thread rightly goes on working, the test counts finished steps (`starved_checks`,
  `player_reads_asked`, `replans_queued`) or checks after whole re-plans (`stays_while_shown`).
- Where the thread acts because a wait ran out, the test must send it no message, as each message
  starts the wait again. `stays_over_lease_ends` renews a lease as the open mixer does, without a
  message, until the controller has acted at two old lease ends (`lone_rounds`), and then compares.
  `drained`, `planned`, `hold_panel` and `next_wake` all send messages or move the lease, so a test
  built on them alone never gets there.

What the hooks record is `#[cfg(test)]`. In the shipped code `Wake` only passes its calls on.

## Options considered

- **A longer fixed sleep.** It fails less often, costs time in every run, and is still a guess.
- **Counting rounds of the idle waiter for a while**, to show that it sleeps. That is a fixed sleep
  again, and it misses every poll slower than the time it looks.
- **One wait with a very long timeout** in place of the two waits of the timer. It could be recorded
  in one place too, but it changes the shipped code only for a test.

## Consequences

- `settle` wakes the waiter itself, so after a change it cannot prove that the change woke it. A test
  of that calls `settle` before the change, if at all, and `wait_for` after it.
- `stays_over_lease_ends` takes about 1.2 s of real time. When the test thread itself was too slow
  to renew the lease, the attempt does not count, and it tries again, five times at most.
- `next_wake` leaves out the steps of the ducking and the starved check. A test about those needs
  another proof, such as `starved_checks`.
- A new reason for the audio controller to wake must be part of `next_wake`, or `nothing_scheduled`
  says too much.
- The timer has an injected clock. The audio controller has none: some of its tests wait, by state,
  until the real 1 s poll (`ANSWER_POLL`) or 600 ms lease (`METER_LEASE`) has passed. This record does
  not decide whether that stays.
- The rule is applied in these two crates. The tests of the other crates were not checked against it.
  New tests of a worker thread follow it in any crate.
- Tests that give the same result on every system are the subject of
  [0073](0073-tests-on-every-system.md).

## Code

- `crates/toolcrab_timer/src/service/mod.rs`: `Wake`, `Shared::slept_in`, `Shared::rounds`, test
  helpers `wait_for` and `settle`.
- `crates/toolcrab_audio/src/service/mod.rs`: `Shared::next_wake`, `Shared::starved_checks`,
  `Shared::player_reads_asked`, `Shared::hold_panel`, `Shared::replans_queued`,
  `Shared::lone_rounds`.
- `crates/toolcrab_audio/src/lib.rs`: test helpers `wait_until`, `drained`, `nothing_scheduled`,
  `stays_while_shown`, `stays_over_lease_ends`, `no_answer_poll`.
