---
description: Document or change the design system.
---

# Identify the rules that govern each component

Use $daedalus for design-system tokens and audits.

- For `extract`, describe observed rules without product edits.
- For `system`, provide a specification or perform an explicitly requested migration.

Write only requested files in the established documentation location. Don't create a competing standard.

1. Trace typography, spacing, color, surfaces, layouts, breakpoints, assets and components from definitions through themes, overrides and consumers to rendered examples.
2. Label requirements `approved`, observed behavior `implemented` and suggestions `proposal`. Cite conflicts separately and apply established precedence. Never average values or infer approval.
3. For a migration, first capture representative consumer renders as expected output. Update definitions and consumers together. Check supported uses before removing obsolete values. Run consistency checks and compare representative renders across affected states, themes and sizes. Fix drift and recheck.

Return the governing sources, requested result and conflicts.

Apply the usual timing rule. Only when a review status is required, put it alone on the last line, after any timing line:

- `BLOCKED` if the requested stage could not be delivered.
- `NEEDS_REVIEW` for unresolved issues or missing proof.
- `READY_FOR_REVIEW` for a verified result.

$ARGUMENTS
