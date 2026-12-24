---
description: Change behavior cleanly at its true source across all consumers.
---

# Change behavior at its source

1. **Trace ownership.** Define what must change and what must stay the same. Follow the change through the controlling source, every affected consumer and the version actually in use. Include the wiring and compatibility work needed to deliver the behavior, even if unnamed. Identify stale wiring as a possible cause. Before edits, the coordinator settles the shared design, assigns boundaries and plans independent work and combined checks.
2. **Specify.** Write a black-box scenario for each change the result needs, whether or not the request names it. Give a realistic starting state, concrete inputs through the public interface and expected outputs from the contract, not the implementation. Add only cases that catch distinct failures. Preserve the exact baseline. Unless explicitly directed otherwise, defer execution until all scoped coding is ready.
3. **Implement.** Make the simplest complete change to the source and affected uses. Work on independent changes in parallel. During coding, run only formatting and linting by default.
4. **Check and simplify.** Start the coordinated pass as soon as all scoped coding is ready, subject to explicit sequencing, holds and code-only stops. Confirm expected failures on the saved baseline and success on the combined changes. Simplify while green. Reuse conventions and dependencies. Preserve compatibility, local edits and unrelated behavior. Regenerate derived files. Remove old paths only after their last supported use ends. Once a one-off removal check passes, remove it before final verification. Keep tests of current requirements, including forbidden effects.
5. **Verify at the destination.** Within that pass, resolve setup, inspect partial effects before retrying and confirm the consumer loaded the change. Exercise the original and excluded cases. Run applicable builds, tests and named checks within limits such as `code-only` or `lint-only`. Never bypass errors or weaken checks. Repair failures, repeat invalidated checks and inspect the final diff.
6. **Deliver.** Say where to use the change. Distinguish observed, simulated, reused and unrun evidence. Include commands and exit details for requested proof or outstanding failures.

$ARGUMENTS
