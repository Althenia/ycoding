# Harness²

## Overview

Harness² has three separate sources of evidence. A recovered failure can teach a repository lesson. A completed local check can show how much work a successful route took. An operator can compare alternatives on a fixed Git snapshot. Only the last path tests a change against a baseline. None of these records grants permission.

The [Harness² research](https://github.com/google-research/harness2/tree/6868817518876de8fd170c6a8354daca273b6191/harness2/core) uses parallel or sequential proposals, selection and a reusable library. YCoding implements its own bounded comparisons in `apps/core/src/session/refinement/`. It does not load research code or let a proposed change modify the verifier, model weights or installed resources.

## Flow

1. With Harness² enabled, Core opens a run checkpoint. [Cue & Recall](./cue-retrieval.md) can offer an active lesson after a relevant tool event. No reflection request runs on the prompt path.
2. At settlement the runner examines the bounded interval since that checkpoint. A gap, missing owner or failed authorization is not usable evidence. Interrupted runs and runs ending in a failed Step can carry a checkpoint for up to 30 minutes in the same process. Restart discards it.
3. For an eligible contrast, the engine schedules at most one background reflection. With no contrast it makes no reflection request. Lifecycle events and consented observations of completed checks are separate from reflection.
4. The engine checks the repository, Session family and agent before and after the call. A saved lesson gets a `session.harness.reflected` receipt. A busy reflector can skip a request rather than queue behind foreground work.

## Contrasts

`signal::Detector` prefers a failed tool call followed by success with different input, the same tool, the same path when present and the same program when present. A nonzero exit or a timeout is not success. It can also use reopened rework with a usable path. A new user input clears pending failure matches. Denials, interruptions, a user message by itself and provider errors alone do not teach lessons. The detector handles at most 512 calls and remembers up to eight pending failures. The runner rejects an interval spanning more than 512 records.

The reflection helper uses the `decision` role with all permissions denied and request source `harness-reflect`. The engine allows one reflection per engine and at most four in the process, bounds the input at 16 KiB and the timeout at 60 seconds. Excerpts are limited to 500 characters. Assignment values in commands are hidden and removed from matching error text. The reply is one lesson or none. A failure is never a reason to bypass a refusal.

## Lessons

Lessons are shared by worktrees of the same repository. A lesson carries a cue and guidance, with a normalized error and tool or a usable repository-relative path. Error matching uses the same `NormalizedError` as Recall. A repeated write from the same source family is not another observation. The ledger records at most 64 source families per entry. Families assigned to an evaluation cannot supply the teaching example.

| State | Meaning |
| --- | --- |
| `candidate` | Stored, not offered. Independent saves add observations, not authority to deliver the lesson. |
| `active` | A previously active lesson remains eligible only while learning is enabled and its key, revision and scope still match. |
| `retired` | Unused for more than 30 days. Neither a lookup nor an independent save reactivates it. |

## Delivery

Cue & Recall owns the event, the matching, the token budget, the added block and the receipt. It shows at most two memories for one event, after the tool results, so earlier request bytes stay unchanged. Harness² adds nothing to a request itself and never changes the system prompt.

For [Meeting engineering review](./meeting-intelligence.md#engineering-review), the host supplies the paths it actually inspected for the current analysis input. The Session runner passes those paths to Cue & Recall as a file-read event. A path mentioned in speech, OCR or a question cannot trigger this event. With Harness² enabled, an eligible active lesson can follow the evidence as a separate, bounded block. The analysis agent has no tools, does not ask a helper to rank lessons and does not send the discussion to Harness² for reflection. The configured Session model performs inference.

Inspect the analysis Session’s [Recall receipts](./cue-retrieval.md#receipts-and-restore), not the prose of a finding, to check delivery. A delivered lesson has a `harness:` source. A withheld match does not send the lesson text, and an abstention alone cannot distinguish a withheld-only selection from a missing match. No inspected paths means no Meeting path cue.

## Proof from use

The control decision comes **after** authority, matching, deduplication, item limits and token fit. Roughly one Session family in five receives the withheld arm. The same family keeps its arm across children and retries. A slot binds a lesson revision and its triggering event. Assignment is not a delivery. A confirmed control opportunity sends no lesson text.

The 24-hour observation window counts distinct assigned families, including non-delivery. `harness status` separates assignments and overlapping lessons from confirmed transport, exposure, rejection, abortion, supersession, ambiguity, retries, timeouts and eviction. Missing follow-up is unknown. A later failure on a path and the return of the same tool error are different outcomes. Neither measures verified task success. Legacy counters stay separate. Counts alone never establish benefit.

### Successful checks

With machine telemetry consent and current repository access, a direct check request in a bound root Session can contribute a `learning.verified` observation. Core matches the named Cargo or Bun commands against completed local tool calls and their runner summaries. A partial report, a skipped or failed test, a repeated check or a different command cannot supply a first-pass win. `task_complete` alone is insufficient. A matching completion receipt must commit with the final assistant response. Missing verification is not a win.

The private window holds at most 64 latest observations, one per root, for at most 30 days. It stores scoped digests and counts, not commands, outputs or prompts. It separates History attempts, scans, receipt reuse and missing ranges. A missing History observation is not zero activity. Rework, downvotes, reverts, removal and consent withdrawal invalidate evidence. The Usage view reports these observations separately from paired experiments.

At promotion of a single eligible prompt, **Receipt-first v1** looks for an earlier verified result from a different root and a different set of named checks. It matches the repository, agent, model selection, test runner, check count, platform and package version. The earlier task must have reused a nonempty History result backed by a scan. Repeating a miss and then finding an unrelated fact does not count. An omitted receipt, a change of source or a mismatch between calls and settled results makes reuse unknown. A stored record without this evidence cannot support a prediction. The reader and writer drop unsupported references but keep independently verified checks. The plan records a prediction, not a new instruction: it adds no model input, starts no lookup and skips no test. The later task must independently meet the same reuse rule to count as following the prediction. Only a paired comparison could establish benefit.

### Bounded experiments

Both experiment kinds reserve from the same machine and repository budget. A preview checks the task and policy only; it does not prove an available model, price, quota, store lease or spare capacity. Execution requires an existing idle local store outside the checkout. A busy store is a refusal, not a reason to stop a running service.

- **Rebuild planning.** `start` reads the committed package manifest and `Cargo.lock`. It asks for rebuild waves over a numbered dependency graph. An independent schedule checks coverage, order and earliest execution. The baseline and general or domain proposals use the same task. Parallel exploration compares independent changes; sequential exploration carries supported changes forward. Adaptive exploration can stop early or restrict depth. A composed variant is run separately. The held-out baseline and composition use a different package. No candidate gets tools or permission to run code. This command can spend provider quota.
- **Source discovery.** `discover` reads three separate committed concepts under `docs/okf/`, each with at least two eligible local sources. It compares individual Git reads with batched reads, checks object identities and sizes against a separate Git query and measures transfer and evaluation on the two unused source groups. Reusing a group is not fresh evidence. After successful transfer a subsequent cycle can compare grouping by directory with a single batch and verify citation bindings too. The learning record separates discovery, verification, later calls and net time. This is local Git work with no inference. A shorter isolated run does not promote a policy to ordinary Sessions.

Rebuild planning records evidence without automatic promotion. Eight independent qualifying pairs with matching graph, snapshot, model, tools and guidance corroborate a comparison but keep the incumbent. A qualifying result must preserve verification, improve on the control, use at least 5% fewer tokens and cost no more. Missing usage, incomplete dispatch and reused holdouts cannot qualify. A later explicit trial may use evidence to order proposals. A historical canary stays visible for audit and manual rollback, but cannot supply guidance or trigger another experiment. Rebuild guidance and source discovery have separate revision chains; neither command edits user configuration. Recovery reconciles dispatched slots against existing receipts. It does not repeat uncertain provider calls.

## Storage

The store is `<YCoding data directory>/repositories/<repo_id>/harness/`, where the repository ID is `repo_` followed by the SHA-256 of the canonical Git common-directory path.

| Path | Contents |
| --- | --- |
| `lessons.json` | Lessons and reflection counters. Writers use `lessons.lock` and atomic replacement. |
| `trials-v2.json` | Revision-bound assignment, transport and follow-up for lesson comparisons. |
| `archived.jsonl` | Lessons moved out to make room. |
| `experience-archive/` | Lesson files written by earlier versions, unchanged. |
| `comparisons/` | Paired reports written by earlier versions, removed after seven days. |

The store holds 900 lessons and uses none of the places in [repository memory](./memory.md). At the limit the lowest ranked lessons (retired first, then candidates, by count and last use) are appended to `archived.jsonl` before the new one is saved, so a save is never refused. A store that is over the limit keeps working and `harness status` says so.

The first time a repository opens with an earlier `experience/` directory, the directory is renamed to `experience-archive/` and every lesson file becomes a candidate. Nothing is deleted.

## Guidance is not permission

A lesson is text that Cue & Recall may add after a tool result. It grants no tool access, edits no configuration value or permission rule, and activates no script or plugin. Native permission and guardrail policy never reads it.

## Operator commands

| Command | Result |
| --- | --- |
| `ycoding-runtime harness status` | Inspect repository lessons, comparison arms, effective trial policy, retained trials, Learning and rollback state. |
| `ycoding-runtime harness preview <manifest>` | Check policy and task limits for a repository-relative package `Cargo.toml`. No trial starts. |
| `ycoding-runtime harness start <manifest>` | Run a permitted, metered rebuild-planning experiment. |
| `ycoding-runtime harness results [<trial-id>]` | Read summaries and stop reasons, with unreported usage left unknown. |
| `ycoding-runtime harness cancel <trial-id>` | Request cancellation of the matching unfinished trial. Confirm settlement in `results`. |
| `ycoding-runtime harness revert <current-revision> <previous-revision>` | Restore the exact preceding rebuild-guidance revision. Stale pairs fail. |
| `ycoding-runtime harness discover <manifest> <study.md> <transfer.md> <evaluation.md>` | Compare committed source checks with disjoint study, transfer and evaluation inputs. |
| `ycoding-runtime harness learning` | Inspect isolated cycles, outcomes, next choice and current policy revision. |
| `ycoding-runtime harness revert-learning <current-revision> <previous-revision>` | Restore the unexpired parent from the same source snapshot. Trial guidance is unchanged. |
| `ycoding-runtime harness restore` | Copies the archived lesson files back to `experience/`, creating each one only where nothing is and never through a link. It counts the lesson files it copied and lists the paths already there (a file, a folder or a link, also a broken one), which it leaves as they are. Each file is first written into a private folder and linked into place, so no partial file takes a lesson's name. A file counts only when the path resolves to it after linking; otherwise it is listed as not restored with its reason, and what is there is left alone. The archive is not changed. |
| `ycoding-runtime harness report <paired-json-file>` | Compares locally recorded or synthetic task pairs. |
| `ycoding-runtime harness validate\|adopt\|rollback` | Reviewed canonical-resource changes, on Linux. |
| `ycoding-runtime harness plugin-init <identity> <binary>` | Confined Rust plugin initialization, on Linux. |

### Operator approval records

The adoption and plugin commands read `$XDG_STATE_HOME/ycoding/harness/approvals.json`, defaulting to `~/.ycoding/state/harness/approvals.json`. A missing file gives no grants. On Unix, the file and its `harness` parent must belong to the effective operator and permit writes by the owner only. The reader rejects a symlink at either entry, malformed records and files larger than 256 KiB. No code path writes this file.

The JSON object requires exactly `schemaVersion` (integer `1`), `resources` (array) and `plugins` (array). Supply empty arrays when no records exist. Every digest is a lowercase, 64-character SHA-256 hex string.

| Record | Required fields |
| --- | --- |
| Resource | `repositoryId` (`repo_` plus a digest), `scope` (`user` or `repository`), `path` (relative resource path), `beforeSha256`, `afterSha256` |
| Plugin | `identity` (identifier), `apiVersion` (positive integer), `binarySha256`, `capabilities` (distinct identifiers) |

Resource records bind a repository, scope, relative path and the exact before and after bytes. Recognized record paths are `AGENTS.md`, Markdown files under `prompts/`, `agents/`, `skills/`, and `commands/`, and text files under `prompts/`. The parser rejects traversal and protected policy and approval paths. Plugin records bind an exact binary and capability set. An approval record supplies no confinement. The ordinary process-extension launcher refuses Rust source files. Rust declarations validate inert export names, typed config defaults, revision 6 hook and event names, and optional tool schemas. Load order uses `(load_seq, identity)`. Within one event, callbacks use `(order, load_seq, identity, export)`. Tools are declared separately from callbacks. Unapproved artifacts are refused before launch. On x86-64 Linux, an operator can explicitly run `ycoding-runtime harness plugin-init <identity> <binary>` with Harness² enabled and an exact zero-capability plugin approval. This entry point uses the fixed `init` export argument and accepts a self-contained executable. It stages the verified bytes in a sealed memory file and uses the system Bubblewrap installation to mount only those bytes read-only in an isolated namespace. It clears the environment, applies a restricted syscall policy that denies socket creation and process creation, and bounds execution time. It refuses initialization on platforms or hosts that cannot establish those controls. The native activation layer can route explicitly supplied Rust declarations through the existing event feed, before/after tool hooks, and namespaced tool registry. It registers routes only after confined initialization succeeds. The current adapter accepts zero-capability declarations without config fields or session-context hooks. Event and hook callbacks receive only the JSON event name and cannot change the original event or tool request. Tools receive one JSON value on stdin and return one schema-validated JSON value on stdout. Each dispatch rereads the artifact and operator approval and uses the same sandbox. The production configuration loader does not install Rust routes while native acceptance is outstanding.

The Linux core has a canonical-resource transaction primitive. It takes a shared operator lease, opens the selected config directory using directory descriptors and requires an exact, current resource approval. Repository scope is limited to the repo config catalog's prompts, agents and skills. It exchanges the approved bytes with the original file and retains the displaced bytes for rollback until settlement. If the owner changes the target before rollback, it preserves the owner edit and retains the displaced file for recovery. The transaction fsyncs its scope, relative path, before and after hashes, and settlement outcomes under `repositories/<repo_id>/harness/adoptions/` in the data root. The journal and adjacent recovery filename share a transaction ID. A journal ending at preparation or application requires reconciliation after interruption. Run `ycoding-runtime harness adopt <user|repository> <resource> <before-file> <after-file>` from the target Git checkout to apply an explicitly approved change. The command requires enabled Harness² and resolves repository identity from the checkout. It prints the committed transaction ID and exits. Use `ycoding-runtime harness rollback <transaction-id> <before-file> <after-file>` with the original payloads to reverse a committed transaction. The rollback verifies the recorded hashes, requires an exact reverse approval, and links its journal to the original transaction. A rollback of an older committed transaction still uses the recorded hashes and requires exact reverse approval.

For a hand-authored candidate, prepare files containing the current and proposed bytes. With Harness² enabled and the exact operator grant in place, run `ycoding-runtime harness validate <user|repository> <resource> <before-file> <after-file>` from the target Git checkout. It checks the same resource policy, grant and current bytes as adoption and prints `valid` on success. It takes no adoption lease and writes no adoption journal. Adoption repeats the checks under its transaction because the operator grant or file can change after validation.

The active built-in role files are `agents/<id>.md`. Shared and model-family templates are under `prompts/` in the same config root. A bound Git Location can also resolve those paths under `repos/<repo_id>/`. Use the [active resource layout](./repository-resources.md) when issuing an adoption approval. Markdown adoption preserves parsed frontmatter, including role and permission configuration, even when the approval matches the proposed bytes. Ambient `AGENTS.md` is plain instruction text.

### Local paired reports

Run `ycoding-runtime harness report <paired-json-file>` to compare locally recorded or synthetic task pairs. Prepare one row per matched task with both outcomes and elapsed milliseconds. Omit unavailable token counts or set them to `null`; the report retains the available measurements and computes a token delta only when both counts have the same basis.

```json
{
  "source": "synthetic",
  "pairs": [{
    "task": "fixture",
    "baseline": {"outcome": "failed", "tokens": 20, "latencyMs": 15},
    "candidate": {"outcome": "completed", "tokens": 30, "latencyMs": 12}
  }]
}
```

The report labels manual synthetic inputs as pipeline fixtures, recorded inputs as observations, and receipts from earlier versions as dry-run pairs. It always returns `improvementEstablished: false` and cannot adopt or approve anything. A report can display that an input declares a fixture verification; it does not execute or attest to that fixture. Use opaque labels and comparable pairs. For externally recorded pairs, `tokenBasis: "measured"` permits a nonnegative integer `costMicrousd`. A cost delta needs measured costs on both sides.

The report command refuses receipts with a missing or expired recording time or a legacy Session or run identifier. It only reads the named file. Managed maintenance removes comparison files from earlier versions on startup and hourly: files that carry a Session or run link, files older than seven days, and more than 256 per repository. It does not delete reports outside managed comparison directories, lessons, approvals or repository knowledge.

## Configuration

The `harness` object applies to a Git Location when composed. Learning and delivery require `enabled: true` and a mode other than `disabled`. A strategy, an empty object or a limit alone does not opt in. Existing records remain available for inspection. **Trials are separately off by default.** A legacy `adaptive` setting is not trial consent. Only the trusted global `ycoding.json` or `ycoding.jsonc` may enable `trials: true`. The file must be regular, not a link. On Unix, both file and parent must be operator-owned and not writable by group or others; the file must have a single link. Repository and inline settings may narrow limits or disable trials, not turn them on. Invalid settings fail closed.

| Field under `harness` | Default | Effect on trials |
| --- | --- | --- |
| `enabled`, `trials` | Both off by default | `enabled: true` opts into repository learning. Trusted `trials: true` opts into experiments independently. Explicit `enabled: false` disables both. |
| `mode` | `sequential` for authorized trials | `sequential`, `parallel` or explicit `adaptive`. `disabled` stops learning and new trials. |
| `steps`, `max_depth` | 2 each | Limit rounds and dependency depth, capped at 4 each. |
| `max_concurrency` | 2 | At most 2 simultaneous probes in parallel mode and 1 otherwise. |
| `max_attempts` | 8 | At most 12 slots. Source discovery needs 7, then 11 for a two-policy comparison. |
| `max_tokens`, `max_cost_microusd` | 32,768 and 1,000,000 | At most 65,536 tokens and 2,000,000 micro-USD per trial. |
| `max_latency_ms` | 120,000 | Wall deadline, capped at 300,000 ms. |
| `min_signals`, `recall_limit` | 1 and 2 | Minimum evidence and maximum reused guidance items (at most 2). Zero recall disables prior guidance. |
| `ceiling.max_items`, `ceiling.max_item_bytes` | 2 and 256 | At most 2 guidance items, each at most 512 bytes. Agent, skill, script and plugin ceiling lists are review-only. |

The rolling 24-hour repository ceilings are 64 attempts, 262,144 tokens and 4,000,000 micro-USD. Machine ceilings are twice those values. Reservations include in-flight work and retain estimates when usage is unavailable. See [request accounting](./provider-efficiency.md#harness-request-accounting) for the distinction between a reservation and actual usage. To interrupt existing work use `cancel`, not a settings change. Check `results` before deciding whether a new task is safe.

## Events

With Harness² on, the runner commits `session.harness.before.1` when a run starts and `session.harness.after.1` when it settles, with `outcome` `succeeded`, `failed` or `interrupted`. These lifecycle records are durable and excluded from public Session logs and event streams.

`session.harness.reflected.1` is public and durable and lists saved lesson IDs. Trial reports and policy decisions live in the private `refinement-v1` journal, not in a public Session transcript.
