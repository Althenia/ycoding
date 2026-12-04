# Agent direction and defect reports

## Changed

- Primary agents read each request for the goal behind it. What a request names are examples of that goal, not its limit: they apply domain knowledge and imagination to work out what a complete result needs, confirm it against the source of truth, cover it and report the scope they covered. After a correction they re-derive the whole scope instead of patching the one item named.
- Primary agents state what done means across the whole scope of a goal, measure progress against that scope rather than against the slice they worked on, and keep working until the measure shows the goal is met.
- Primary agents group examples of one defect and use the product inventory to identify affected screens and shared components before splitting independent fixes. They reuse the running backend across worktrees and report a connection failure when starting another runtime is ruled out.
