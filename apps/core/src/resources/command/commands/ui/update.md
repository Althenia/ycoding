---
description: Change one UI detail in place.
---

# Change only the requested UI detail

1. Locate the exact instances. Compare appearance and behavior with the reference and neighboring controls. Before editing, define checks for both the requested difference and what must remain unchanged.
2. Edit the controlling source at the narrowest appropriate scope. If the request covers all instances, verify them all. Otherwise isolate the change from unrelated uses of a shared definition. Preserve unrelated content, layout, interactions and interfaces.
3. Compare renders across relevant sizes, states and themes, including both sides of affected breakpoints. Exercise affected actions. Check adjacent states and sibling instances. Fix and recheck deviations.

Return the updated detail, comparison and material limits.

Apply the usual timing rule. Only when a review status is required, put it alone on the last line, after any timing line:

- `BLOCKED` if no update was possible.
- `NEEDS_REVIEW` for remaining differences or unchecked effects.
- `READY_FOR_REVIEW` if the change is verified and adjacent behavior preserved.

$ARGUMENTS
