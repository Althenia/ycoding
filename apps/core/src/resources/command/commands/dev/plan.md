---
description: Map missing outcomes to owned tasks, dependencies, and verification proofs.
---

# Plan the work that remains

The plan is the deliverable. Describe future actions without performing them. Return it in chat unless asked to save it. Never edit product code. For a test plan, describe cases and expected results, not test execution. A request to draft or explain first stops at the draft. Do not run tests or produce evidence at that stage. If the user separately requests test authoring and execution, use the project runner once when permitted unless directed otherwise. Separate actual failures, setup errors and future checks.

1. Inspect the supplied directory for actual filenames and read the relevant materials before declaring gaps. Work backward from the requested outcome to find unstated dependencies, affected groups and checks. Walk through it as each person involved, from first step to last, and plan every step they need. Compare the full target with the scope and exclusions. Set aside verified results. Don’t assume a stack, owner or tool.
2. Start with the first concrete action. Group coupled work and mark what can run in parallel. Cite known paths and identify unknowns.
3. For each unit, name the outcome, behavior to protect, owner, source, consumers, exclusive writes and prerequisites. Give the black-box scenario that proves completion and unlocks dependent work, with concrete inputs and expected outputs. Plan test authoring first, parallel implementation and a coordinated verification pass unless the requested order differs.
4. For each domain, keep one owner across repositories. State parallel work and helper effort (none or low for lookups). For interrupted dependencies, verify effects and repair links without replay. For Git, preserve local inputs, compare changed paths if the target advanced, rebase linearly and recheck affected behavior. Stop at the requested delivery point.
5. Resolve each uncertainty with a check and an action for each possible result. Include rollback, compatibility and data safeguards where needed.

Choose the simplest complete route yourself and write each open choice as its value, such as “invoices are due in 14 days”, never “follow policy” or “unresolved”. No step starts with “choose”, “decide” or “define”; it states what you chose. Plan one delivered change without milestones, checkpoints or interim versions. Don't hand choices back to the user.

$ARGUMENTS
