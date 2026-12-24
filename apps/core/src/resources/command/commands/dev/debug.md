---
description: Find the first broken rule and fix every affected path.
---

# Restore the expected behavior

1. **Reproduce.** Confirm the contract, failing input, environment and version. Add the narrowest failing scenario the defect allows to the feature's suite. Exercise the public interface. For regressions, compare with a known good version. Change shared state only if the fix requires it. Restore anything changed solely for diagnosis.
2. **Isolate.** Trace the failure to the first broken rule. Choose a check that distinguishes competing causes. For intermittent failures, capture a bounded sequence of events and their conditions. Don't add sleeps.
3. **Repair.** Fix the source and affected paths in scope. Make the test pass with the simplest complete change, then refactor while it stays green. Never suppress errors or weaken checks. For test or setup assignments, preserve product behavior and give a minimal reproduction of any product defect.
4. **Verify.** Confirm the corrected version loaded. Exercise the original failure and a nearby unaffected case. Finish the interrupted operation.
5. **Report.** Save the proven cause and fix as a `troubleshooting` memory concept in the appropriate scope unless one exists. Return the result, cause, checks and residual impact.

$ARGUMENTS
