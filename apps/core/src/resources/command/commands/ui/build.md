---
description: Build working UI from a supplied design.
---

# Build working views from the supplied design

Use $design-to-code for design parity.

1. **Map the design.** Match frames, exports and specifications to screens, states, content and actions. Preserve identifiers and reference priority. Trace each action to its visible result. Fill missing interaction and recovery details from existing conventions even when a reference shows only the happy path. Locate missing required assets while building unaffected views. Don't edit the design or invent features.
2. **Define success.** Before building each journey, define its black-box check: a user action and the expected visible result or reference render. Preserve the baseline and defer execution to the coordinated pass by default.
3. **Build until it passes.** Reuse components. Use semantic controls with real actions and data. Keep markup and styles simple and self-explanatory without comments. Adapt layout to content. Cover appropriate loading, empty, error, disabled, hover, active, focus, keyboard, labeling and reduced-motion behavior.
4. **Check the loaded build.** Resolve setup and confirm the intended version loaded. Complete the journeys. Compare renders at reference sizes, affected breakpoint boundaries and themes. Check alignment, omissions, extras, long content, overlap and clipping. Fix and recheck differences.

Return working view locations, key interaction and visual checks, missing assets and unverified states.

Apply the usual timing rule. Only when a review status is required, put it alone on the last line, after any timing line:

- `BLOCKED` if there is no usable build.
- `NEEDS_REVIEW` for outstanding differences or missing proof.
- `READY_FOR_REVIEW` for a verified match.

$ARGUMENTS
