---
description: Refresh styling while preserving behavior.
---

# Refresh the styling and preserve behavior

Use $daedalus for the visual refresh.

1. Map the reference and existing design rules to screens, components and visual properties. Unless asked otherwise, preserve structure, identity, routing, content, contracts, interactions, keyboard access and business behavior. Capture that behavior in journey checks before restyling.
2. For `review-first`, return the direction, screens and implementation mapping, then stop without edits. Otherwise implement the refresh.
3. Share styles when all uses agree. Use scoped variants elsewhere. Remove only superseded styles that no supported use still needs.
4. Verify that the journey checks still pass. Compare actual renders at affected widths, breakpoints, states and themes. Check focus, motion preferences and existing actions. Fix regressions at the source and repeat affected checks. Return the requested result and material differences.

Apply the usual timing rule. Only when a review status is required, put it alone on the last line, after any timing line:

- `BLOCKED` if the requested stage was impossible.
- `NEEDS_REVIEW` for unresolved issues or missing evidence.
- `READY_FOR_REVIEW` if that stage is verified and complete.

$ARGUMENTS
