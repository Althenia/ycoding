# Session guardrails

Status: **Implemented**

Session guardrails are a Location-scoped safety service whose decisions apply to one durable root Session and every descendant Session in that family. They are independent from agent tool permissions and shell sandboxing. Core enforces only rules loaded from configuration; it has no built-in command classifier.

## Ownership

- Schema owns rule, request, reply, counter, status, and ephemeral event shapes.
- Core owns rule parsing, default-rule bootstrap, matching, family resolution, pending reviews, approvals, and counters. Runtime discovers the rule directories from configuration.
- Protocol and Server expose status, pending requests, and `once | always | reject` replies through Session-location middleware.
- TUI owns rehydrated review queues, parent-view handling of child requests, review interaction, and sidebar status.

## Evaluation contract

Every guarded side-effect boundary submits:

- the acting Session ID;
- an action identifier;
- one or more resources;
- bounded metadata (for example the shell working directory).

Core resolves the durable root Session by following parent IDs. Pending reviews, approvals, and concurrency counters are keyed by that root ID, while the request retains the acting child Session ID for attribution.

A tool-originated pending request retains its canonical `source: { messageID, callID }` when available. Request origin derives from that source and the native event identity, not prose. Authenticated native/browser replies and existing delegated native policy retain their authority checks. Native Dots decisions bind the exact source, candidate, revision, and live root-family access; prompt text cannot settle them.

The decision order is:

1. with `guardrails.enabled: false`, allow (capacity caps still apply);
2. the first custom source layer with a matching rule or invalid configuration decides: nearest repository `Config.Directory`, then broader repository directories, then the global config directory;
3. within that layer, a top-priority matching `deny` denies; otherwise enabled invalid configuration reviews mutation actions with `configuration.invalid`; otherwise the top-priority matching rule decides `allow`, `ask`, or `deny`;
4. no matching rule allows.

Within one source layer, rules sort by descending numeric priority, then deterministic lexical file path and rule ID. A rule matches when one of its action patterns matches the action and one of its resource patterns matches any resource. Patterns use the permission wildcard: `*` matches any text, `?` one character, and a trailing ` *` also matches the bare prefix. Read tools (`read`, `glob`, `grep`, `webfetch`, `websearch`) are not reviewed for invalid configuration.

Shell classification checks the complete command, each safely unwrapped segment and its literal command spelling. Each check uses the same configuration layers. A deny in any check blocks the command. All distinct `ask` rule IDs must be covered.

An `ask` result whose matched rule IDs have all been approved with `always` for the root family and matching [command scope](#human-review) in a compatible execution mode (`full_access` grants apply in both modes; `sandboxed` grants apply only while `sandboxed`) is allowed without a request. A `deny` result is never bypassed.

JSON/JSONC configuration recovery treats `guardrails` as one security unit. It accepts `enabled`, `max_concurrent_shells`, `shell_wait_seconds`, `max_concurrent_subagents`, and `max_pending_reviews`. Any invalid value or other property, including `decide_reviews`, `decide_hard_reviews`, and `hard_review_expiry_minutes`, replaces the object with `{ "enabled": true }`; omitted caps resolve to 8 concurrent shells, 8 concurrent subagents, and 16 pending reviews. `GET /api/config/diagnostics` reports the source path, `jsonPath: "$.guardrails"`, the rejection reason and message, and `failClosed: true`. Invalid permission rules likewise fail closed in their global or agent ruleset.

## Guarded boundaries

The current runtime evaluates guardrails immediately before supported side effects:

- model-facing shell and direct Session shell;
- Session ACP connections, including Antigravity capacity probes, under `shell` with the executable and arguments as the resource;
- edit, write, and patch commits;
- durable subagent creation;
- mutation-capable or process-like MCP execution;
- computer and browser tool actions.

A permission approval cannot bypass a guardrail decision. A guardrail approval cannot widen the agent's effective permission policy.

Rules match the strings each tool presents. A shell rule sees the command text; it is not a shell interpreter, so aliases, scripts, substitutions, quoting variants, and equivalent spellings are not recognized unless a pattern names them.

## Autonomy

The root family's guardrails mode is Manual (default), Approve for me (`approve_for_me`), or Auto; descendants read the root choice.

- Auto approves every `ask` review deterministically, including default dangerous rules, custom rules, and invalid-configuration reviews, with or without defer, and records `guardrail.decided` with `decision: "allow"`. It has no model fallback.
- Approve for me evaluates every `ask` review (default dangerous rules, custom rules, and invalid-configuration reviews) through the hidden `decision` reviewer model with `SessionDecisionContext` and bounded read-only workspace inspection tools (`inspect_read`, `inspect_list`, `inspect_search`). It approves once only when confident (`>= 0.6`) and escalates fail-closed to the user (live dock, or review box while defer is on) on risk, uncertainty, refusal, timeout, unavailable helper, or error.
- Manual waits for a typed review, or with Defer on enters the durable review box with reason `disabled` and fails the waiting action with `Guardrail.DeferredError { requestID, itemID, ruleIDs }` without running it.
- A `deny` rule blocks in every mode, including requests marked `skip_review`.
- Changing the root family to Auto or Approve for me reconciles its pending reviews once under that mode's rules without replaying actions or creating grants. An unrelated Session cannot settle them.

Entering defer converts pending Manual reviews across family Locations into review-box items. Interruption or shutdown ends the waiting action and prompt; restart never replays it.

Historical provenance stays decodable as recorded: `session.guardrail.escalated.1`, `session.guardrail.dismissed.1`, decision choices (`allow | deny | escalate | approve_all | approve | reject`), grades, and `authority: "baseline" | "yolo"`. New code records no escalation, dismissal, grade, or authority.

## Default rules

On backend startup and whenever the global config directory is initialized, Core creates the global `guardrails/` directory and each missing default rule file. It never modifies an existing file; a deleted default is recreated. A user disables a default with `enabled: false`.

| File | ID | Decision | Resources |
| --- | --- | --- | --- |
| `destructive-git.md` | `destructive-git` | `ask` | `git reset --hard*`, `git clean -f*`, `git clean -df*`, `git clean -xf*`, `git clean -xdf*`, `git clean -dxf*`, `git checkout -- .*`, `git restore --worktree*`, `git restore *--worktree*`, `git branch -D*` |
| `force-push.md` | `force-push` | `ask` | `git push --force*`, `git push -f*`, `git push*--force*`, `git push* -f*` |
| `destructive-sql.md` | `destructive-sql` | `ask` | `*drop table*`, `*drop database*`, `*drop schema*`, `*truncate *`, `*delete from*`, and their uppercase forms |
| `home-root-deletion.md` | `home-root-deletion` | `deny` | `rm -rf <target> *` and `rm -fr <target> *` for `/`, `~`, `~/`, `$HOME`, `$HOME/` |
| `dangerous-removal.md` | `dangerous-removal` | `ask` | Recursive/force `rm` on `$VAR`, `/*`, `~/*`, `..*`, `rm -r -f *`, `rm --recursive --force*`, `find *-delete*`, `find *-exec rm*`, `xargs*rm*` |
| `inline-script-execution.md` | `inline-script-execution` | `ask` | `eval *`, `sh/bash/zsh/dash/ksh -c *`, `python/python3 -c *`, `node/perl/ruby -e *`, pipe to `sh`/`bash`/`zsh` |
| `shell-substitution-and-redirection.md` | `shell-substitution-and-redirection` | `ask` | Process substitution (`*<(*`, `* >(*`), `*/dev/tcp/*`, `*/dev/udp/*`, background `* &` / `* & *` |
| `privilege-and-system-mutation.md` | `privilege-and-system-mutation` | `ask` | `sudo`, `doas`, `pkexec`, `su`, `chmod 777`, `chown -R`, `dd ... of=/dev/*`, `mkfs`, `fdisk`, `diskutil erase`, `shutdown`, `reboot`, `kill -9 -1`, `killall` |
| `remote-code-and-exfiltration.md` | `remote-code-and-exfiltration` | `ask` | `curl`/`wget` piped to shell/python, `curl` file upload flags, `scp`, remote `rsync`, `nc`, `ncat` |
| `dangerous-sed.md` | `dangerous-sed` | `ask` | `sed -i*`, `sed * -i*` |

Every Git and deletion pattern also appears with a leading `* ` so it matches after a chained command. All defaults apply to the `shell` action.

## Human review

A review request blocks the guarded operation until the user replies. Every review offers:

- `once` permits that operation attempt;
- `always` permits the attempt and records a private `session.guardrail.approved.2` event on the root Session ([durable schema](../apps/schema/src/session_event.rs));
- `reject` fails the blocked operation.

The grant binds rule IDs and execution mode. Shell grants also carry `commandScope`, the SHA-256 of the JSON-encoded sorted, distinct [shell grant keys](../apps/core/src/tools/policy/shell_prefix.rs). These are literal executable prefixes for safely parsed POSIX segments or the exact line for the fallback. The event contains no command text. A non-shell grant cannot cover a shell request. Neither version appears in public Session logs. MCP and Dots receive a resolved guardrail notification with reason `approved`, never the grant or its command scope. Version 1 retains its rule-ID semantics; a missing execution mode defaults to `sandboxed` and directory-only records grant nothing.

Descendants share grants across Locations and restarts until the family is deleted. A `sandboxed` grant applies only while sandboxed; a `full_access` grant applies in either mode. Core checks current rules before reuse and again before applying a live approval. A deny always blocks. An approval cannot settle a pending ask with changed rule IDs. A matching live shell `always` also settles other pending asks with the same root, command scope and rule IDs, in admission order and subject to the shell limit. `once`, Goals and advisory judgments supply no reusable approval.

Parent Session views may answer reviews created by descendants in the same root family. An unrelated Session receives a not-found response. The first valid reply atomically claims the pending request; a concurrent or later reply receives a not-found response.

## Counters

The implemented family caps are:

- concurrently running shells;
- concurrently running subagents;
- pending human reviews.

Reservations are acquired before the side effect and released after success, failure, cancellation, interruption, or service shutdown. A shell over its cap waits up to `shell_wait_seconds` (default 60) for a slot in arrival order; subagents and reviews over their caps fail at once. The caps apply when `guardrails.enabled` is `false`.

Defer-entry conversion isolates each producer kind and Location; one failed conversion does not skip later kinds or descendants. A committed revert atomically withdraws affected reviews and grants with its removed message range. Every withdrawal retains a replayable System notice.

## Custom policy files

Core parses direct `guardrails/*.md` children, not a recursive tree, under the global config directory and every discovered repository `Config.Directory`. Each enabled file defines one rule in YAML frontmatter with `id`, `decision` (`allow | ask | deny`), non-empty `actions` and `resources`, `reason`, and optional `priority` (default 0) and `enabled` (default `true`). Any other decision, including `hard_review`, makes the file invalid. The Markdown body is operator-facing explanation and is not model instruction.

An enabled invalid file is reported in status and fails mutation actions closed with review at its source layer's position; it does not erase or reorder other layers.

## API and events

The public operations are:

```text
GET  /api/session/:sessionID/guardrail
GET  /api/session/:sessionID/guardrail/request
POST /api/session/:sessionID/guardrail/request/:requestID/reply
POST /api/session/:sessionID/guardrail/request/:requestID/cancel
POST /api/session/:sessionID/guardrail/request/:requestID/retry
```

`Guardrail.Request` carries `id`, `created`, `rootSessionID`, `sessionID`, `action`, `resources`, `ruleIDs`, `reason`, and optional `risk`, `escalation`, `coordinationEscalation`, `metadata`, and `source`. `Guardrail.Status` carries `rootSessionID`, `customRules`, `approvals`, `blocked`, `counters`, `invalidFiles`, and optional historical `dismissals` and `decisions`. Each decision entry and durable `session.guardrail.decided.1` event carries optional `decidedBy` (`manual | decision-model | coordinator`) and optional `source` (retained when the review origin is a tool call, including deferred review-box settlements in `apps/core/src/session/review.rs`): client manual replies (including `reject`) record `manual`, decision-model settlements record `decision-model`, coordinator reconsiderations record `coordinator` (with legacy read fallback from `actor: "coordinator"`), and auto-rule settlements, unknown/legacy records, cancellations, and unattested Native Dots replies omit `decidedBy`. `Guardrail.RuleDecision` is `allow | ask | deny`.

`session.guardrail.request.cancel` returns 204 and `session.guardrail.request.retry` returns `{ data: Guardrail.Request }`; both return `GuardrailRequestNotFoundError` (404) when the request is not pending for that root family.

Every pending request this runtime creates carries `created`, the epoch milliseconds of its first ask; a request without it has no reported age. Clients treat a pending request as stale once its age reaches `Guardrail.staleAfterMs` (900 000 ms). A pending review does not expire. Cancelling a pending request closes it fail-closed under the root-family lock: the request leaves the pending list, `guardrail.cancelled` carries `reason: "cancelled"`, a durable `session.guardrail.decided` records `reply: "reject"` with that `reason`, the reviewed rule IDs and tool-call source, and the waiting action fails with "Guardrail review was cancelled. This action did not run." The pending-review reservation is released. A closed request records no model incident, so issuing the same action later opens a new review. Retry re-publishes `guardrail.asked` for the unchanged request and returns it; it never settles the review. Recorded `expired` reasons remain decodable. A `guardrail.cancelled` event without `reason` means the waiting tool call ended.

Every settlement that removes a pending request publishes `guardrail.replied`, `guardrail.deferred`, or `guardrail.cancelled`.

Guardrail asked, replied, and decided events are ephemeral. Durable Session history owns approvals, review-box items, and closed-request outcomes. Pending review state is process-local and rehydrates through the request API on client reconnect; backend shutdown ends pending reviews and their waiting actions.

The Reply body is the public union `once | always | reject`. Deferred items are decided only through `session.review.decide` (see [session](./session.md#root-family-defer-execution-mode-and-category-authority)); an approval admits one identical re-issued request from the same Session by fingerprint, after evaluation and deny checks, and is consumed durably. A review-box `always` also records the item's rule IDs and any shell command scope as a root-family approval. The review-box guardrail payload keeps `hardReview` (always `false`) and `directories` (always empty) for durable history.

Single-use review grants bind the action, ordered resources, working directory, matched rule IDs, and canonical request metadata. Review events retain fingerprints and redacted payloads, not raw mutation bodies or MCP argument values.

## Notification contract

At the 500 ms checkpoint, an unresolved guardrail review is eligible for one root-owned **Guardrail approval needed** alert. Resolution before the checkpoint suppresses the episode. The [terminal attention settings](../docs/configuration.md#clitui-configuration) gate the event and its delivery channels independently. **Status only** is the default; **Include text** may add only the matching Session title. The system notification requires an unfocused terminal. The event cue uses `permission`.

## Security invariants

- Only configured rules review or deny actions; no rule means allow.
- A `deny` rule cannot be bypassed by Auto, `skip_review`, a reply, or an approval.
- Typed review decisions settle reviews only; they never change rule evaluation, permissions, or denies.
- Raw rule file content and command history are not rendered in the sidebar.
- An enabled invalid rule file never silently disables its layer; mutation actions are reviewed.
- `always` approvals are durable root-family rule-ID approvals that survive restarts, apply in every process sharing the database, and are checked only after fresh evaluation still asks.
- Descendants cannot escape root-family policy or counters.
