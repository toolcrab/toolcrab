# 0143. The tests also run on one core before a pull request, and a timing test is fixed at its first failure

- Status: Accepted
- Date: 2026-12-30

Decided by the owner on 2026-12-30, after the release of 0.6.0.

## Context

All tests passed on the 18-core Mac of the developer: 10802 passed, 0 failed. Then one test of the
speech player failed on a GitHub macOS runner, on `main` and again on the release pull request. A
Windows runner failed one launcher test once in the same days.

A red run is expensive. A GitHub macOS runner is hard to get: a job often waits 15 minutes and then
fails without a runner. The release of 0.6.0 lost about 35 minutes to reruns before the test was
fixed.

[0131](0131-tests-wait-on-state.md) says how a test of a worker thread waits. It does not say how to
find the tests that do not follow it, and a fast machine does not show them.

## Decision

1. **Before a pull request the whole test suite also runs on one core, on Linux.** The build uses all
   cores, only the tests are pinned:

   ```sh
   export TOOLCRAB_OS_WORDS=macos
   cargo test --workspace --no-run
   taskset -c 0 cargo test --workspace --no-fail-fast
   ```

   On one core libtest runs the tests one after another, and every real thread of a test competes
   with the test's own thread. A slow CI runner does the same.
2. **A timing test that fails on a GitHub runner is fixed at its first failure.** It is not rerun, and
   it is not called "flaky".
3. **The diagnosis comes before the fix:**
   - A test cause: the test counts on a timing that the product does not promise. The test is fixed.
     It waits for a real condition, never for a longer sleep.
   - A product cause: the product is fixed, not the test.

## Options considered

- **The whole run on one core** (chosen). The first one took 746 s after the build, on an 8-core Linux
  virtual machine pinned to one core. It found two more failing tests at once, in the clipboard and
  in text-to-speech. A loop over one crate on one core found a third, in the recorder. Two of the
  three fail on the 0.5.0 tree too: they were old, and nobody had seen them.
- **Only the whole run on the fast machine.** This is what was done before. It saw none of these
  failures.
- **Load on macOS:** `taskpolicy -b` with 12 or 30 busy processes in the background. macOS cannot pin
  a process to one core. The old failing test of the speech player passed every time.
- **One core with many test threads:** `--test-threads=8` or `16`. All tests passed. The default
  thread count on one core is what finds the failures.
- **Busy loops on the same core next to the tests.** They did not reproduce the failure of the speech
  player test either.
- **A one-core job in CI.** Not tried, and not rejected: it stays open. It would add about 12 minutes
  of runner time to every pull request.

## Consequences

- Six tests were fixed that day. Five had a test cause. One had a product cause: the recorder read
  its device-glitch counters after it had released the caller of `pause()`, so a glitch right after
  the pause was reported as a gap of a paused recording. A rerun would have hidden that bug.
- The fixes hold on one core. The recorder test failed 4 of 5 runs before, the text-to-speech test 4
  of 6, and the clipboard test failed at the second try. After the fixes these three and the launcher
  test passed 20 of 20.
- A second whole run on one core, with these fixes in, took 738 s and found one more launcher test:
  10535 passed, 1 failed. A loop over the launcher tests on one core did not repeat that failure:
  the old test failed 0 of 12 runs, and the fixed test 0 of 24. A delay put into the test rig for
  the check forced the failure: 3 of 3 runs failed before the fix, and 3 of 3 passed after it.
- **The one-core run finds this class of fault, not every instance.** No local method reproduced the
  GitHub failure of the speech player test itself. One whole run can also show a failure that a
  loop on one core does not repeat. That is why rule 2 exists.
- Each pull request costs about 12 minutes more, plus the build, and needs a Linux machine or virtual
  machine.
- No check enforces the step. The list "Before a pull request" in `CLAUDE.md` does not carry it yet.

## Code

No code carries the rule. The fixes of the day are in these commits:

- `6999a180`: the speech player test.
- `02352733`: the recorder, the product cause.
- `30511d4c`: the text-to-speech, clipboard and launcher tests.
- `390715ff`: the launcher test of the files that are still listed.
