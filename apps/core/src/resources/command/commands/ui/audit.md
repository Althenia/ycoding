---
description: Audit and rank usability and accessibility defects.
---

# Rank barriers to completing the task

Use $daedalus for design and accessibility criteria. Audit without edits.

1. Identify journeys, version, references and sampling limits. For a full audit, compare the requested surfaces with actual routes and entry points; mark any unexamined surface explicitly. Start locally. Preserve recorded controls, actions, order and outcomes in traces. Missing evidence means unchecked, not failed. Seek access only when required to observe a state. Continue where accessible.
2. Follow navigation, data, feedback and completion. Check preservation of work and inspect relevant loading, empty, disabled, validation, error and recovery states.
3. Test keyboard use, focus visibility, order, escape and restoration. Check names, roles, headings, labels, errors and announcements against platform standards.
4. Compare renders across relevant themes and breakpoints. Inspect contrast, scaling, reflow, long content and reduced motion. Don't infer behavior from exports or appearance from clicks.
5. Group findings by cause. Can the user finish with the tested input method? If not, or if data or access is lost, use `blocker` even when another input method works. Otherwise use `major` for substantial harm and `minor` for lesser deviations.

Keep finding severity separate from audit status. For each finding, give conditions, steps, expected and actual results, impact, violated rule, location and the smallest likely correction. State coverage gaps. Separate observations from judgments.

Apply the usual timing rule. Only when a review status is required, put it alone on the last line, after any timing line:

- `BLOCKED` if no audit was possible.
- `NEEDS_REVIEW` for findings or unchecked requirements.
- `READY_FOR_REVIEW` if all requested states were checked without findings.

$ARGUMENTS
