---
description: Redesign a failing flow without losing features.
---

# Remove friction without losing features

Use $daedalus for the redesign. Locate the friction in the existing journey. Map every capability to a journey check that must keep passing in the proposed flow. Preserve content, features, error handling, accessibility, navigation, deep links, contracts and business rules unless explicitly changed.

Return the redesigned flow working in the product unless the user asks only to explore or specify. Compare meaningful structures when requested or when the choice matters.

- **Explore** (`explore-only`): Recommend a direction. Explain the trade-offs and retained behavior. Stop without edits.
- **Specify** (`spec-only`): Return a build-ready specification and feature mapping. Cover hierarchy, navigation, actions, responsive layout, transitions, accessibility, validation, recovery and relevant states. Don't implement.
- **Build** (default): Write the new flow checks first and apply the shared red-green rule. Implement directly with established components and styles unless the brief changes them. Fix setup. Exercise entry, completion, errors and recovery. Verify every mapped feature. Compare renders across relevant sizes, themes and states. Correct gaps and recheck. Show what improved and where retained features live.

Apply the usual timing rule. Only when a review status is required, put it alone on the last line, after any timing line:

- `BLOCKED` if the requested stage is undeliverable.
- `NEEDS_REVIEW` for defects or missing evidence at that stage.
- `READY_FOR_REVIEW` for a verified result with feature parity.

$ARGUMENTS
