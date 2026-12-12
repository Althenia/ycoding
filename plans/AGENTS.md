# Plans guide

`plans/` holds working plans, proposals and verification notes for work that is in progress or recorded for later. Nothing here is current behavior, and nothing here may override source, `docs/` or `specs/`.

## Rules

- Never cite a plan as behavior, and never copy its claims into `docs/`, `specs/`, the web site or a release note without checking them against source first. The [documentation index](../docs/README.md#not-current-behavior) lists `plans/` under Not current behavior.
- Plans go stale: they may cite paths, packages or commands that no longer exist (several name `packages/` directories this workspace does not contain). Verify before you act on one.
- Do not edit a plan to make it match shipped behavior. When the work lands, put the behavior in the owning `docs/` page or `specs/` contract and remove the plan; Git history keeps removed plans.
- Put a plan here only when it is temporary. Durable contracts go to [`specs/`](../specs/README.md), durable behavior to `docs/`, and active work tracking to issues.
- Keep secrets, private URLs, machine-local paths and raw logs out of plans.
- Writing style follows the [authoring rules](../docs/README.md#authoring-rules), except that a plan may state what is proposed or planned, labeled as such.

## Checks

No test reads these files. Check each path, command and link a plan names before you add or change it, and label each result as run, reused or unrun.
