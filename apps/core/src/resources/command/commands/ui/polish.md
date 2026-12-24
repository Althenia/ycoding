---
description: Align visual details with established UI.
---

# Match visual details to neighboring screens

Use $daedalus for typography, color and spacing rules.

1. Compare the reference and established components under matching conditions. Check spacing, alignment, typography, contrast, borders, elevation and geometry. Prioritize readability and usability. Capture reference renders as the expected output before editing.
2. Correct the style that controls the difference. Change a shared definition only if every use needs the change. Resolve conflicts rather than stacking overrides. Preserve content, hierarchy, layout, brand and interactions.
3. Compare new and original renders across relevant widths, themes and states. Check long text, focus, reduced motion, interactions and adjacent uses. Fix regressions and recheck. Report the result and remaining differences.

Apply the usual timing rule. Only when a review status is required, put it alone on the last line, after any timing line:

- `BLOCKED` if polishing was impossible.
- `NEEDS_REVIEW` for discrepancies or incomplete comparisons.
- `READY_FOR_REVIEW` for verified alignment without observed regressions.

$ARGUMENTS
