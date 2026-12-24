---
description: Specify a new UI and build only on request.
---

# Design the path to the user's goal

Use $daedalus for art direction and design-system rules. Identify the task, content and success state. Use references, available capabilities and conventions. Separate proposed features from existing ones. Make the choices yourself.

Choose the stage from what the user wants to end up with:

- **Explore** (`explore-only`): Compare meaningful alternatives on the same task and states. Recommend one, explain the trade-off and stop without edits.
- **Specify** (default or `spec-only`): Return a build-ready specification without product edits. Save only on request. Describe each state as a user action and its expected visible result. Cover hierarchy, reading and focus order, responsive layout, components, styling, actions, feedback, keyboard, accessibility and motion. Include applicable loading, empty, validation, error, recovery, disabled and focus states.
- **Build** (when they ask for a working UI): Turn the action–result pairs into failing checks, then implement until they pass. Reuse suitable components. Exercise required transitions and compare renders across applicable states, sizes and themes. Correct discrepancies and recheck.

Return the requested stage and material limits.

Apply the usual timing rule. Only when a review status is required, put it alone on the last line, after any timing line:

- `BLOCKED` if that stage could not be delivered.
- `NEEDS_REVIEW` for defects or missing proof at that stage.
- `READY_FOR_REVIEW` if the requested stage is complete and verified.

$ARGUMENTS
