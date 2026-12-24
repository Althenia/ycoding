---
description: Repair UI defects without redesign.
---

# Fix the failing state without a redesign

1. **Reproduce.** Record the trigger, expected and actual results, version and display conditions. Write a reproduction for the saved baseline; follow the shared coding-first execution order. Compare a nearby working case. Trace content, events, state, layout and styles to the first wrong decision.
2. **Repair.** Fix the source and affected uses with the simplest complete change that passes the check. Preserve unrelated layout, branding, content and behavior. Don't use clipping, arbitrary offsets, delays or weaker checks. Resolve setup and confirm the corrected build loaded.
3. **Exercise the flow.** Repeat the action and check sibling paths. For Retry, arrange a valid failure through a fixture or external response. Observe the error, use the real control and verify the request, attempt count and final UI.
4. **Compare renders.** Check before and after against the reference at relevant adjacent widths, themes, states and motion preferences. Test affected behavior separately. Repair and recheck gaps. Give the result, cause and proof.

Apply the usual timing rule. Only when a review status is required, put it alone on the last line, after any timing line:

- `BLOCKED` if no repair was possible.
- `NEEDS_REVIEW` for remaining defects or evidence gaps.
- `READY_FOR_REVIEW` if the repair is verified across affected uses.

$ARGUMENTS
