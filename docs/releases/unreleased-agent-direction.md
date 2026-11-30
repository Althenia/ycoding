# Agent direction and defect reports

## Changed

- Maintained primary agents and subagents treat the latest explicit directive as the decision. It overrides any conflicting earlier directive, agreement, plan, hold or pause, and agents do not argue against it, make it stricter, or add a condition, hold or pause of their own. They state a contradicting fact or concrete risk once in one sentence and proceed in the same turn.
- They answer a direct question with the verified answer first in definite terms, check an open fact before replying, and do not reply with a guess or a promise to check or act later.
- They treat a complaint or pointed question about behavior that looks wrong as a request to fix it. Within the reported or requested scope, they fix a placeholder, unknown, unverified or contradictory value in an existing field, state, label or rule at the source that should supply it instead of hiding, relabeling or explaining it.
- Primary agents handle several instructions at once. When several arrive together, or a new one arrives while work is running, they start every independent one in the same turn alongside the running work, leave none waiting or dropped, and account for each one in the reply.
- They do not run live verification unless the task explicitly authorizes it. They verify a change with deterministic offline checks instead of exercising a production or deployed system, the installed service, an external service, a real account or real data, and they report live behavior as not verified.
