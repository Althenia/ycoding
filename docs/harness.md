# Recursive harness adaptation

## Overview

Harness² in YCoding is a Rust implementation, in `apps/core/src/harness`, of the structure described in Google Research's Harness² ([repository](https://github.com/google-research/harness2), [paper](https://arxiv.org/abs/2610.14224)). It combines a task-level Propose–Probe–Compose loop, which refines the guidance for the current task, with a persistent reflection loop, which stores evidence-backed lessons for later tasks. Both loops work over eight harness components. Each Session run prepares one harness version before its first Step, appends that version's guidance to the system prompt of every Step, and reflects after the run settles.

### Relationship to the research

The upstream project is a separate Python framework under the Apache-2.0 license. It runs OpenCode or Codex executors on the JobBench, LAB and WorkBuddy-Bench benchmarks, and its README states that it is not an officially supported Google product. YCoding does not vendor, call or depend on that code.

YCoding borrows these concepts from the research:

- The eight editable components: system prompt, guardrails, memory, tool guidance, subagents, skills, scripts and plugins.
- Task-level recursion as a contrastive Propose–Probe–Compose step, scaled either as parallel candidates or as sequential steps.
- Harnessing-level recursion: lessons from each task update persistent guidance for later tasks.

YCoding implements these parts itself:

- The engine, the content-addressed revision store, the authorization ceiling, the Session hooks and the durable `session.harness.*` events.
- The `adaptive` and `disabled` modes and the `min_signals`, token, latency and ceiling settings. The upstream benchmark runner has none of them.
- Probes that are helper-model dry runs, and experiences stored as OKF concepts.

Three consequences matter when reading this page:

- A probe is a helper-model dry run. It sends the task text and a candidate's guidance to a helper model under an agent whose permissions are all denied, with an instruction that no tools exist. No tool executes and no recorded trajectory is replayed. The research probes with real executions.
- A harness item is guidance text. All eight components render as `## Harness <component>` system text, and no item is an executable file.
- The research reports benchmark results for its own system. They are not YCoding measurements, and the dry-run comparisons on this page establish no task-quality gain.

Harness revisions are immutable, and every worktree of a repository shares one store because the store is keyed by the repository's Git common directory.

### Flow

Each stage is detailed under [Round](#round). Authorization is a rule check the engine applies twice, not a separate event stage. The event stages are baseline, propose, probe, compose and adopt, and reflection also reports under adopt.

1. Baseline. The Session runner calls `harness_hooks::prepare`, which calls `Engine::prepare`. The engine asks `Prober::baseline` to dry-run the task under the starting harness.
2. Propose. `Proposer::propose` returns up to `steps` candidates, each a set of edits to harness items.
3. Authorize. `rules::authorize` checks every edit against the `Ceiling`, and the engine drops a candidate that has a rejected edit.
4. Probe. `Prober::probe` dry-runs each remaining candidate.
5. Compose. `Proposer::compose` selects edits. The engine keeps an edit only when a probe contrast supports it, and authorizes it again.
6. Evaluate the composition. A matched native replay yields an advisory contrast or a refusal. It never publishes a revision or contributes its proposed text to Step guidance. The isolated fixture harness exercises `Versions::publish` against a temporary store only after an independent execution oracle verifies the exact composition.
7. Reflect. After the run settles, the runner calls `harness_hooks::reflect`, which calls `Engine::reflect`. `Proposer::reflect` drafts lessons, and the engine records them through `Experiences::record`.

On every Step, the runner calls `harness_hooks::apply`, which appends the prepared version's guidance and the recalled experiences to the system prompt.

### Components

| Component | What an item is at run time |
| --- | --- |
| `system-prompt` | Guidance text. The reserved key `canonical:user:AGENTS.md` is never rendered into Step guidance. |
| `guardrails` | Guidance text. An item can be added and never replaced or removed. Native guardrail policy does not read it. |
| `memory` | Guidance text. It is not a record in the memory service. |
| `tool-guidance` | Guidance text about tool use. It does not change which tools a Step offers or their schemas. |
| `subagents` | Guidance text. A key is allowed only when `ceiling.agents` lists it. It does not define or launch an agent. |
| `skills` | Guidance text. A key is allowed only when `ceiling.skills` lists it. It does not register or activate a skill. |
| `scripts` | Guidance text. A key is allowed only when `ceiling.scripts` lists it. Nothing runs it. |
| `plugins` | Guidance text. A key is allowed only when `ceiling.plugins` lists it. Nothing loads it. |

Every item renders as a part headed `## Harness <component>` followed by `### <key>` and its content.

## Guidance is not permission

Publishing a harness revision changes only the text that `harness_hooks::apply` appends to a Step's system prompt. It grants no tool access, edits no configuration value or permission rule, and activates no script or plugin. Outside the harness module, only that function (`apps/core/src/session/runner/harness_hooks.rs`) and the helper-model dry runs (`apps/core/src/session/harness_probe.rs`, `apps/core/src/session/harness_proposer.rs`) read a version's items. The runner appends the guidance after it has prepared the Step's tool set.

Harness guardrail items are prompt text. `rules::authorize` (`apps/core/src/harness/rules.rs`) lets a revision add a guardrail item and refuses to replace or remove one. Tool calls are admitted by the native guardrail policy, a `Guardrails` service held by the tool policy (`apps/core/src/tools/context/policy.rs`). Its admission input carries the Session, the action and its resources, never a harness item.

Two changes beyond prompt text exist, and each runs only through an explicit operator command:

- Canonical resource changes (`AGENTS.md`, prompts, agents, skills and commands) apply through `ycoding-runtime harness adopt`, with an exact approval record, on Linux. When a native dry run proposes a replacement for the user `AGENTS.md`, it records only an advisory evaluation and leaves the file unchanged (`apps/core/src/harness/engine.rs`).
- Rust plugin initialization runs through `ycoding-runtime harness plugin-init` with an exact approval record, on Linux with enabled Harness² (`apps/runtime/src/bin/ycoding-runtime.rs`).

The harness reads `approvals.json` and has no code path that writes it. See [Operator approval records](#operator-approval-records).

## Harness and versions

A `Harness` maps each `Component` to a list of `Item`s (a key and its content). A `Version` is an immutable snapshot with a content-addressed id (`hv_` plus 32 hex characters of the SHA-256 of the parent id and the canonical harness), its parent, the edits that produced it, a creation time and the session that adopted it. The empty harness is the root version and always exists.

The runtime writes versions under `<YCoding data directory>/repositories/<repo_id>/harness/`. The repository ID is `repo_` followed by the lowercase hexadecimal SHA-256 of the canonical Git common-directory path. Linked worktrees share the same ID and version store. For existing revisions, the runtime can read a missing pointer or version from `<YCoding state directory>/harness/<repo_id>/` and then `<YCoding data directory>/harness/<repo_id>/`. It ignores unscoped harness state.

`FileVersions` stores one JSON file per version plus a `current` pointer. Both a direct version read and a read through `current` reject a stored version if its embedded ID differs from the requested ID or if its parent and harness do not reproduce that ID. A store without a `current` pointer starts at the empty root version; a pointer to a missing version is an error.

`publish(version, expected)` holds a lock shared by publishers to the same store while it compares and updates `current`. It returns `Error::Conflict` if the current ID differs from `expected`. `Engine::prepare` treats a conflict as a skip with the reason `conflict`: it does not reload the head, and the run uses the starting harness, which is the empty root revision plus the head's guardrail items. A new version must be a child of `expected` and its ID must match its parent and harness. A version that already exists with identical content is accepted without a parent check, which is how a rollback repoints `current`.

Two operations carry the name rollback. `Controller::rollback`, implemented by `Engine::revert`, repoints `current` to an already stored version through `publish` against the head it just read. It emits `session.harness.rolled-back` when the replaced version records an adopting Session. The Session runner and `ycoding-runtime` do not call it. `ycoding-runtime harness rollback` reverses a committed canonical-resource transaction and leaves the version history unchanged; see [Operator approval records](#operator-approval-records).

## Modes

`Settings.mode` selects how `Engine::prepare` behaves.

| Mode         | Behavior                                                                                                                                  |
| ------------ | ----------------------------------------------------------------------------------------------------------------------------------------- |
| `disabled`   | Engine level: returns the current version and emits a skipped event. Nothing runs and `reflect` records nothing. The session runtime does not install a harness for this mode. |
| `adaptive`   | Runs a baseline. Proposes when there is a completed baseline and a recalled, evidence-backed failure or the signal count reaches `min_signals`. |
| `parallel`   | Evaluates up to `steps` candidates in one round when a baseline is available. |
| `sequential` | Runs with one probe in flight at a time. Later rounds require a verified preceding revision; native dry runs stop after the first round. |

The native baseline is one dry run with no settled execution signals. In adaptive mode with the default `min_signals`, an observed recalled failure can make a completed baseline worth evaluating. A missing, exhausted, silent or failed native baseline never serves as one side of a pair. `min_signals: 0` permits screening any completed baseline. No recalled match is missing evidence, not evidence of a successful trajectory.

## Round

YCoding uses dry-run comparisons for its current task probes. The fixture checks exercise that mechanism and provide no measured task-quality gain. Task adaptation and reflection are separate loops. Every task starts with the ordinary runtime resources and any additive harness guardrail guidance. Prior execution edits are available through evidence and lineage; the task does not inherit them. The task can reuse evidence-backed lessons through the proposal and composition inputs.

1. **Baseline.** `Prober::baseline` dry-runs the task text under the base harness: one helper-model request with every permission denied and no tool executed. It returns an `Execution` (outcome, tokens, latency, signal counts) plus a `Replay`. The native `Replay` holds only the note `dry-run: no tools executed`, the probes ignore it, and nothing from a recorded trajectory is reused.
2. **Propose.** The proposer receives the task, the base version, the current baseline, recalled lessons with evidence and recent earlier probe results. It can propose separate invariant and domain edits within `steps`. The scope describes where an edit applies. The same authorization ceiling applies to both. The engine drops candidates beyond the limit, candidates for another base, duplicates and empty edits, then recomputes each candidate's harness from its edits.
3. **Authorize.** `rules::admit` checks every candidate edit against the `Ceiling` with `rules::authorize` before the candidate is probed (see below). A candidate with any rejected edit is dropped whole.
4. **Probe.** `Prober::probe` dry-runs each candidate under the same conditions as the baseline. In `sequential` mode, the engine waits for each probe to finish before starting the next. In `parallel` mode and when `adaptive` mode runs probes, candidates run in chunks of up to `max_concurrency`. The engine divides the remaining token budget equally among the probes in each chunk. It starts the chunk only if each probe can receive at least one token and latency budget remains. Reported costs count against the budget even when a result is rejected. Tokens add up across probes, and latency adds the slowest probe per chunk. A probe can support keeping its edits only if it completes within its budget and reports the expected candidate ID.
5. **Compose.** `Proposer::compose` selects the edits to keep. The engine keeps an edit only when it appears in a probed candidate, has a contrast with non-empty `better` evidence and a non-empty observation, and passes authorization again against the running harness. The composed harness must also fit `max_items`. Everything else lands in `dropped` with a reason.
6. **Evaluate the exact composition.** The native runtime probes the composed revision on the same task and within the remaining budget. A matched result supporting every retained edit without a reported regression is `advisory-only`: a comparison of replies, not a verified improvement. The run keeps its starting harness. A fixture can exercise version publication in isolation, when an independent oracle verifies a better outcome for the exact composition. Publication is still subject to authorization and compare-and-swap; a rival publication wins.

The proposer, composer and reflector call a helper under the `Decision` role, with the sources `harness-propose`, `harness-compose` and `harness-reflect`. The baseline and every probe use the `Prompt` role with the source `harness-probe`. Each call runs under the Session's selected agent with every permission denied. The model is that agent's `model` when set, then the role's `efficiency.helper_models.decision` or `efficiency.helper_models.prompt` selection, then the Session model, then the catalog default. When no model resolves, a proposal call is unavailable and the run records `proposal-unavailable`, and a baseline or probe records a failed `Execution`.

## Authorization

The `Ceiling` describes what a session may change; no edit can exceed it.

- `skills`, `agents`, `plugins` and `scripts` list the keys that may be set or removed in the matching component.
- `max_item_bytes` bounds the content of one item and `max_items` bounds the total item count.
- Guardrail items can be added. They can never be replaced or removed.
- Removing an item that does not exist is invalid.

Harness guardrail items are prompt text. The native tool policy reads `guardrails/*.md` separately and applies it with the standard guardrails and the Session's permission ceiling, with or without Harness². Standard denies and hard reviews remain part of native policy. Custom files are evaluated from the nearest applicable configuration directory to the global directory, in descending priority and then lexical file order within a directory. Neither generated guidance nor an operator grant for prompt bytes can edit or replace this policy.

### Operator approval records

The native preparation path reads `$XDG_STATE_HOME/ycoding/harness/approvals.json`, defaulting to `~/.ycoding/state/harness/approvals.json`. A missing file gives no grants. On Unix, the file and its `harness` parent must belong to the effective operator and permit writes by the owner only. The reader rejects a symlink at either entry, malformed records and files larger than 256 KiB. Invalid records stop harness preparation. The repository's versions, adoption journal, experiences and dry-run receipts instead live under `$XDG_DATA_HOME/ycoding/repositories/<repo_id>/harness/`, defaulting to `~/.ycoding/data` for the YCoding data directory. A repository's Task display name and the local `tasks/` scratch directory do not determine `<repo_id>`.

The JSON object requires exactly `schemaVersion` (integer `1`), `resources` (array) and `plugins` (array). Supply empty arrays when no records exist. Every digest is a lowercase, 64-character SHA-256 hex string.

| Record | Required fields |
| --- | --- |
| Resource | `repositoryId` (`repo_` plus a digest), `scope` (`user` or `repository`), `path` (relative resource path), `beforeSha256`, `afterSha256` |
| Plugin | `identity` (identifier), `apiVersion` (positive integer), `binarySha256`, `capabilities` (distinct identifiers) |

Resource records bind a repository, scope, relative path and the exact before and after bytes. Recognized record paths are `AGENTS.md`, Markdown files under `prompts/`, `agents/`, `skills/`, and `commands/`, and text files under `prompts/`. The parser rejects traversal and protected policy and approval paths. Plugin records bind an exact binary and capability set. An approval record supplies no confinement. The ordinary process-extension launcher refuses Rust source files. Rust declarations validate inert export names, typed config defaults, revision 6 hook and event names, and optional tool schemas. Load order uses `(load_seq, identity)`. Within one event, callbacks use `(order, load_seq, identity, export)`. Tools are declared separately from callbacks. Unapproved artifacts are refused before launch. On x86-64 Linux, an operator can explicitly run `ycoding-runtime harness plugin-init <identity> <binary>` with Harness² enabled and an exact zero-capability plugin approval. This entry point uses the fixed `init` export argument and accepts a self-contained executable. It stages the verified bytes in a sealed memory file and uses the system Bubblewrap installation to mount only those bytes read-only in an isolated namespace. It clears the environment, applies a restricted syscall policy that denies socket creation and process creation, and bounds execution time. It refuses initialization on platforms or hosts that cannot establish those controls. The native activation layer can route explicitly supplied Rust declarations through the existing event feed, before/after tool hooks, and namespaced tool registry. It registers routes only after confined initialization succeeds. The current adapter accepts zero-capability declarations without config fields or session-context hooks. Event and hook callbacks receive only the JSON event name and cannot change the original event or tool request. Tools receive one JSON value on stdin and return one schema-validated JSON value on stdout. Each dispatch rereads the artifact and operator approval and uses the same sandbox. The production configuration loader does not install Rust routes while native acceptance is outstanding.

The Linux core has a canonical-resource transaction primitive. It takes a shared operator lease, opens the selected config directory using directory descriptors and requires an exact, current resource approval. Repository scope is limited to the repo config catalog's prompts, agents and skills. It exchanges the approved bytes with the original file and retains the displaced bytes for rollback until settlement. If the owner changes the target before rollback, it preserves the owner edit and retains the displaced file for recovery. This operator command does not publish a Harness guidance revision. The transaction fsyncs its scope, relative path, before and after hashes, and settlement outcomes under `repositories/<repo_id>/harness/adoptions/` in the data root. The journal and adjacent recovery filename share a transaction ID. A journal ending at preparation or application requires reconciliation after interruption. On Linux, run `ycoding-runtime harness adopt <user|repository> <resource> <before-file> <after-file>` from the target Git checkout to apply an explicitly approved change. The command requires enabled Harness² and resolves repository identity from the checkout. It prints the committed transaction ID and exits. Use `ycoding-runtime harness rollback <transaction-id> <before-file> <after-file>` with the original payloads to reverse a committed transaction. The rollback verifies the recorded hashes, requires an exact reverse approval, and links its journal to the original transaction.

For a hand-authored candidate, prepare files containing the current and proposed bytes. With Harness² enabled and the exact operator grant in place, run `ycoding-runtime harness validate <user|repository> <resource> <before-file> <after-file>` from the target Git checkout. It checks the same resource policy, grant and current bytes as adoption and prints `valid` on success. It takes no adoption lease and writes no adoption journal. Adoption repeats the checks under its transaction because the operator grant or file can change after validation.

The active built-in role files are `agents/<id>.md`. Shared and model-family templates are under `prompts/` in the same config root. A bound Git Location can also resolve those paths under `repos/<repo_id>/`. Use the [active resource layout](./repository-resources.md) when issuing an adoption approval. Markdown adoption preserves parsed frontmatter, including role and permission configuration, even when the approval matches the proposed bytes. Ambient `AGENTS.md` is plain instruction text. A rollback of an older committed transaction still uses the recorded hashes and requires exact reverse approval.

On Linux, if native instruction policy permits user `AGENTS.md` and the file fits both size limits, the task loop can include it in a dry run and evaluate a replacement in the same instruction block. The comparison is advisory and exports no proposal bytes. Canonical resources can change only through the explicit operator commands with reviewed payloads and the exact repository, scope, path and byte grant.

## Experiences

After the task settles, the reflection loop records scoped lessons from the execution and composition. Later tasks can recall those lessons and revisit their applicability to the new baseline.

`Proposer::reflect` turns a completed task into `Experience` records: a cue, a lesson, evidence, a confidence, the applicability (domains, components, agents) and the harness change it concerns. `Strategy` keeps successes and failures apart and `Basis` keeps observed facts apart from assumptions.

`Engine::reflect` normalizes every record before storing it: empty cues or lessons are discarded, ids become lowercase slugs, confidence is clamped to 0–1, and a success is discarded unless the task completed. In adaptive mode reflection runs after a task with settled evidence or a task that did not complete. Advisory edit text and verdicts do not become experience inputs or scope later lessons.

Evidence comes from the runtime, not from the model. After a run settles, the runner reads the Session records written since the run started and builds an `Evidence` value from them: each settled tool call with its name, call id and result status, and the Goal status of the Session or of the Goal that owns it. The `Evidence` type also has an `errors` list, and the Session runner never fills it. The run's own error reaches reflection only through the execution outcome, which becomes `failed` with that error text. The `Evidence` is reduced to an `Observation` whose durable identity is `obs-` followed by the first 16 hex characters of the SHA-256 of the Session id, the Step count and the evidence references. The same Session, Step count and evidence always produce the same identity.

The reflection input carries these references as an `evidence` array of `{id, kind, excerpt}` objects, in this order: `observation:<id>`, `session:<id>`, `step:<n>`, one `tool:<name>:<call id>:<succeeded|failed>` per settled tool call, and `goal:<status>`, at most 64 in all. An `error:<message>` reference exists for an `Evidence` that carries errors, so the Session runner path never produces one. The model cites supporting references by copying their `id` values; it quotes nothing else.

`Engine::reflect` keeps exact citations, in citation order and without duplicates. At least one citation must point to a settled tool result, Goal status or error for the experience to be `Observed`. Observation, Session and Step IDs provide context but are not evidence by themselves. `Observed` does not establish that the lesson is true or current. An experience without a matching settled fact is `Assumed`, has no evidence and has confidence at most 0.5. The full reference set is never substituted for a citation.

Experiences live in their own memory collection, separate from the Location's ordinary repository memory. The native runtime builds a memory service whose base path is `<YCoding data directory>/repositories/<repo_id>/harness/experience/` and records experiences in its repository scope, under `<YCoding data directory>/repositories/<repo_id>/harness/experience/repository/<repo_id>/`. Recall searches that collection first. When it returns fewer than `recall_limit` matches, recall fills the remaining slots from the Location's repository memory, which is `<YCoding data directory>/memory/repository/<repo_id>/` by default, and skips IDs already found.

Recall returns an experience as `Observed` only when it is not tagged `assumed` and has at least one stored evidence reference. Guidance includes only recalled experiences that are `Observed` with evidence, so an assumed experience never reaches a later Session's guidance. Experiences are stored with `verified: []`; reflection never records verification.

`MemoryExperiences` stores each experience as an `Experience` OKF concept at `experiences/<id>` in a memory scope, using the memory service's experience support, and recalls them with the task text. Recall drops an experience whose applicability lists agents that exclude the task's agent. It also drops an experience whose applicability lists domains when the task names domains and shares none. The Session runner builds every task with an empty domain list, so on that path only the agent test filters. Memory requires every experience to cite evidence as a reference, so each evidence string is stored percent-encoded under a `harness://evidence/` resource and decoded on recall; an experience with no evidence is stored with the `harness://assumed` marker, tagged `assumed`, and comes back with empty evidence. The linked change is stored as the version id followed by the percent-encoded edit summaries, truncated to the reference limit.

## Configuration

The `harness` runtime object configures adaptation for a Location in a Git repository. Set `"harness": { "enabled": false }` in `ycoding.jsonc` to switch off adaptation while preserving its mode and limits. Set `enabled` to `true` to activate the selected mode. The runtime installs no harness hooks when the Location has no Git repository, the object is absent, `enabled` is false, or the mode is `disabled`. In those cases a Session run makes no preparation, proposal, probe, composition or adoption, recalls no experiences, appends no harness guidance to the Step system prompt, records no reflection, makes no extra provider requests and emits no `session.harness.*` events. Repository versions and experience concepts stay on disk while adaptation is off. A configuration change applies when the Location is recomposed after the configuration files change; a Session run that started earlier keeps the mode it began with. With harness hooks installed, every Session run prepares a harness version and recalls experiences before the first Step, appends harness guidance to the Step system prompt, and records a reflection after the run settles. The guidance has one part per item of the version in each of the eight components (`system-prompt`, `guardrails`, `memory`, `tool-guidance`, `subagents`, `skills`, `scripts`, `plugins`), written as `## Harness <component>`, `### <key>` and the content. Every recalled experience with `Observed` basis and at least one evidence reference adds a part `## Harness <component> experience`, `### <cue>` and the lesson, for each component in its applicability, or for `system-prompt` when it names none. An observation settled in one Session is therefore recalled into the guidance of later Sessions for every component it concerns. Fields merge independently in normal configuration order.

| Field | Type | Default | Meaning |
| --- | --- | --- | --- |
| `harness.enabled` | boolean | `true` when the object is present | Controls adaptation independently of mode and budgets. |
| `harness.mode` | `adaptive` \| `parallel` \| `sequential` \| `disabled` | `sequential` | Selects the behavior in the Modes table when a `harness` object is present. `disabled` switches the harness off entirely, as described above. |
| `harness.steps` | positive integer | `1` | Candidates probed per round. |
| `harness.max_concurrency` | positive integer | `2` | Maximum probes in flight in `parallel` and `adaptive` modes. `sequential` always runs one at a time. |
| `harness.max_depth` | integer 1 to 255 | `1` | Rounds in `sequential` mode. |
| `harness.max_tokens` | positive integer | `200000` | Token budget for one preparation. |
| `harness.max_latency_ms` | positive integer | `600000` | Latency budget for one preparation. |
| `harness.min_signals` | non-negative integer | `2` | Signal count at which `adaptive` mode judges a baseline insufficient. |
| `harness.recall_limit` | non-negative integer | `5` | Experiences recalled per task. |
| `harness.ceiling.skills`, `.agents`, `.plugins`, `.scripts` | array of names | empty | Keys an edit may set or remove in the matching component. |
| `harness.ceiling.max_item_bytes` | positive integer | `4096` | Largest content of one item. |
| `harness.ceiling.max_items` | positive integer | `64` | Largest total item count. |

A probe is a dry replay: it sends the task to the helper model with the candidate's items for all eight components and executes no tools.

## Request and execution order

The native runner assembles the selected agent prompt, initial instructions and enabled harness guidance into ordered system text parts. It lowers the Session transcript separately as ordered user, assistant and tool messages. The provider adapter turns those two collections into its wire format.

OpenAI Responses starts a fresh request with a system item in `input`. Function calls and results carry a shared `call_id`. A stored continuation with `previous_response_id` sends the continuation slice.

```json
{
  "model": "example-model",
  "input": [
    {"role": "system", "content": "Use the project conventions."},
    {"role": "user", "content": [{"type": "input_text", "text": "Read the sample."}]},
    {"type": "function_call", "call_id": "call_sample", "name": "read", "arguments": "{\"path\":\"sample.txt\"}"},
    {"type": "function_call_output", "call_id": "call_sample", "output": "Sample text"}
  ]
}
```

Anthropic Messages sends initial system text as top-level `system` blocks. Assistant `tool_use` and user `tool_result` blocks share a tool-use ID.

```json
{
  "model": "example-model",
  "max_tokens": 512,
  "system": [{"type": "text", "text": "Use the project conventions."}],
  "messages": [
    {"role": "user", "content": [{"type": "text", "text": "Read the sample."}]},
    {"role": "assistant", "content": [{"type": "tool_use", "id": "toolu_sample", "name": "read", "input": {"path": "sample.txt"}}]},
    {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_sample", "content": "Sample text"}]}
  ]
}
```

Prompt source precedence selects the contents before assembly. For the built-in prompt catalog, an existing `<config>/repos/<repo_id>/` prompt or role file takes precedence over its global counterpart. The selected role's explicit system text takes precedence over a model-family fallback. Global and applicable project `AGENTS.md` are independent instruction sources; the runner renders them in the initial instruction snapshot, then records changes at Step boundaries without rewriting the earlier snapshot. The extension host derives its registration order from configured position and uses that order for Session context callbacks. Probe concurrency and sequential rounds are controlled by the harness settings.

| Collection and position | Source | Cache stability |
| --- | --- | --- |
| `tools` array | Available tool definitions, canonicalized and sorted by tool name after request transforms | Stable while the tool set, schemas and options stay the same |
| System text, first | Selected agent prompt, or the eligible model-family prompt when the agent has no system text | Stable while the resolved prompt bytes, agent and route stay the same |
| System text, next | Initial built-in instructions, global and applicable project `AGENTS.md`, memory guidance, references, sorted skill summaries, then applicable MCP and Project guidance | The Session pins initial instruction values for the current epoch. Changes append chronology instead of replacing the initial snapshot |
| System text, after request transforms | Enabled harness version guidance and evidence-backed experience excerpts | Pinned for the prepared run. A later run can change it |
| History in Session order | User and assistant messages, tool calls and results, durable instruction updates and activated skill bodies | Prior items can be reused as the tail grows. Compaction and other context changes can start a new prefix |
| Recall at the recorded history position or current tail | Restored recall slots and newly selected repository or delegation evidence | Fresh recall is a volatile user message. Restored recall keeps its recorded position |

The JSON key order has no cache semantics. Claude forms its cache prefix as `tools`, then `system`, then `messages`. OpenAI Responses exposes the order of items within `input` and a separate `tools` field. YCoding uses supported route-specific cache options and does not infer OpenAI's internal prefix order from the JSON layout. [Claude prompt caching](https://platform.claude.com/docs/en/build-with-claude/prompt-caching)

## Events

When Harness hooks are installed, the native Session runner commits `session.harness.before.1` before preparation and records `session.harness.after.1` when the run settles. Both records carry `sessionID` and the same opaque `runID`, which is the before record's event ID. The after record also carries `outcome`: `succeeded`, `preparation-failed`, `failed` or `interrupted`. These internal lifecycle records are durable but excluded from public Session logs and event streams.

The stage events are public and durable, all at version 1: `session.harness.evaluated`, `session.harness.proposed`, `session.harness.probed`, `session.harness.composed`, `session.harness.adopted`, `session.harness.rolled-back` and `session.harness.reflected`. Clients receive them as part of the public Session log.

`Events::emit` receives an `Event` for each stage: `Baseline` (signal count and whether the harness was judged insufficient), `Proposed`, `Probed` (candidate, outcome, tokens, latency), `Composed` (kept and dropped counts), `Adopted` (version and parent), `RolledBack` and `Reflected`. `Baseline`, `Skipped` and `CanonicalAdopted` details all map to `session.harness.evaluated`, which carries `stage`, `mode`, `signals`, `insufficient` and an optional `skipReason`. A skipped or `CanonicalAdopted` event reports zero signals and `insufficient: false`, and an unrecognized skip reason becomes `unknown`. The engine defines `CanonicalAdopted` and does not emit it. A `Skipped` detail carries the stage's reason, such as `baseline-sufficient`, `no-candidates` or `verification-failed`. If the proposal helper does not return usable text, the reason is `proposal-unavailable`; text without a JSON `candidates` array yields `proposal-invalid`. In either case the Session runs without Harness guidance, and a successful ordinary run records the paired after event as `preparation-failed`.

The runner records the lifecycle pair itself. The stage events go through an `Emitter` that queues each event and appends it from a background task. A failed append logs a warning and drops that event, so the stage events are a best-effort record of a run.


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

The report labels manual synthetic inputs as pipeline fixtures, recorded inputs as observations, and native receipts as dry-run pairs. It always returns `improvementEstablished: false` and cannot adopt or approve anything. A report can display that an input declares a fixture verification; it does not execute or attest to that fixture. Use opaque labels and comparable pairs. For externally recorded pairs, `tokenBasis: "measured"` permits a nonnegative integer `costMicrousd`. A cost delta needs measured costs on both sides. Native receipts carry estimated tokens, elapsed milliseconds and no monetary cost; measured helper usage and pricing, when available, come from durable provider request records (`harness-probe`, `harness-propose`, `harness-compose`, `harness-reflect`). Reflection omits the token total when any observed Step lacks a credible total.

Native evaluation writes report-ready JSON under `<YCoding data directory>/repositories/<repo_id>/harness/comparisons/`. Each batch records a round, its base revision, findings classified as settled-observation, baseline screening or insufficiency, or missing baseline, and an opaque digest for each eligible or rejected candidate. The composition batch links the eligible candidate digests that supplied its edits. Matched but incomplete or over-budget pairs cannot support a revision; unavailable, mismatched or unmeasured results are unpaired, with no delta. A missing or stale receipt is not a verdict or proof that an evaluation ran. A fresh opaque task ID groups rounds. Citation digests use a separate random salt held only during evaluation. Receipts do not retain Session, run or event IDs, prompt text, tool arguments, or model replies. An observation from prior work can motivate a candidate, but does not by itself establish present applicability or improvement. Operational telemetry counts evaluation rounds and records preparation time, failures, and appended guidance bytes; those metrics measure runtime activity, not quality.

The report command refuses native receipts with a missing or expired recording time or a legacy Session or run identifier. It only reads the named file, so copying or touching a receipt does not renew it. Managed maintenance prunes owned comparison files on startup, hourly, and before new writes. It removes legacy files that carry a Session or run link, expires files after seven days, and keeps at most 256 completed receipts per repository. Cleanup requires a regular file in a managed comparison directory whose native payload matches its filename. Legacy unlinkable files with no recording time age out by modification time, but the report command does not serve them. Cleanup does not resolve Session IDs and also covers legacy receipts whose Session has already been removed. It does not delete reports outside managed comparison directories, Harness versions, approvals, or repository knowledge.
