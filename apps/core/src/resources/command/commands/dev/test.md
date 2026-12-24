---
description: Author tests/fixtures, repair test setup, and run verified checks.
---

# Test the promised behavior

Use $writing-test for case design. Match the requested scope: design, authoring, fixtures, setup, execution or a combination. Run-only means no source edits. For a draft or design, explain what each case tests and why, then stop before execution or evidence generation. For authorized runs, use the project runner.

## Define the scenarios

- For comprehensive coverage, enumerate the in-scope behaviors across all relevant sources and reconcile differences. For each, identify the business conditions and combinations that change the result. Map them to feasible inputs, expected outputs and supporting rules. Keep the mapping when grouping cases. Flag gaps and infeasible cases rather than dropping them or counting them as passes.
- Keep smoke selection separate from comprehensive coverage. Apply shared data requirements to every affected suite, including prerequisites for each action. Verify the starting state, not just that fields are populated. Use authorized reference data to understand valid values and relationships, not to copy sensitive records or impose one example’s setup on every case.
- Derive normal, boundary and failure expectations from the contract, not the implementation. Write one coherent suite with one scenario per behavior callers depend on. Give each scenario a realistic starting state, an action through the public interface and an observable outcome.
- Keep only feasible cases that catch distinct failures. Never add tests for their own sake or for coverage. For new or changed behavior, write tests first. For implementation work, defer baseline and candidate runs to the shared combined pass by default. Run-only requests need no coding phase.
- Keep assertions for current requirements, including forbidden effects. A one-off check that a retired implementation is gone is temporary: once it passes, remove it. Never discard a regression test merely because it is negative or now passes.

## Run the intended selection

1. Check required access, dependencies, data limits and isolation. Confirm what the consumer will run, including uncommitted edits, additions and deletions. Run in the task worktree or transfer or rebuild from it. Don't wait for a commit, optional reference or unrelated review.
2. Run only named cases when the user limits execution to them. Otherwise include the named cases and other required coverage of new and affected behavior. Retain required end-to-end tests and run the full suite when required. Parallelize independent cases only within available capacity. Coordinate shared builds and test environments with other owners.
3. Simulate only designated external boundaries. Match operation, destination, arguments and metadata strictly. Detect missing and unexpected calls.

## Exercise recovery

- Send a representative failure to the real handler. Assert retry or fallback, attempt limit, final state and no duplicate effects.
- For UI recovery, arrange an immediate valid failure. Wait for the visible error, use the real Retry control and check the request, count and final UI. Never wait through unrelated timeouts or change product or shared timers.
- When required, verify event delivery, scheduling and elapsed time separately. Measure elapsed time in the required environment.

## Resolve failures and account for each run

1. Distinguish startup, setup, test, simulated dependency and product failures. Compare actual calls, the contract, configured expectations and loaded rules. Fix the responsible source in scope, refresh the consumer and check a valid and invalid case. Preserve assertions. Never change product behavior for test-only work. Give a minimal reproduction for out-of-scope defects.
2. Resume interrupted work and rerun affected cases. A fresh full run repeats previous passes in the same new invocation. Mark invalidated attempts partial. Reconcile passed, failed, blocked, skipped and unrun cases against each selection. Never count retries as extra cases or mix attempts.
3. Deliver the requested originals from that run. Open, navigate or play them at the destination. Check links and version. Return direct links to each requested artifact, using required paths as labels. Distinguish seeded, simulated and live results. Include version, command and exit for requested proof or failures. Don't create unsolicited reports.
4. After the last consumer, remove your disposable fixtures and verify cleanup under the shared rules. Preserve requested evidence and report dependencies.

$ARGUMENTS
