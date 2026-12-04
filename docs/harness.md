# Recursive harness adaptation

The harness module (`apps/core/src/harness`) proposes and tests small changes to model guidance for the current task. Its eight components cover system prompts, guardrail guidance, memory, tool guidance, subagents, skills, scripts and plugins. It can publish a guidance revision after a dry-run comparison and record evidence-backed lessons for later Sessions. Publishing guidance does not edit configuration, change tool permissions, or activate scripts or plugins.

## Harness and versions

A `Harness` maps each `Component` to a list of `Item`s (a key and its content). A `Version` is an immutable snapshot with a content-addressed id (`hv_` plus 32 hex characters of the SHA-256 of the parent id and the canonical harness), its parent, the edits that produced it, a creation time and the session that adopted it. The empty harness is the root version and always exists.

The runtime writes versions under `<YCoding data directory>/repositories/<repo_id>/harness/`. The repository ID is `repo_` followed by the lowercase hexadecimal SHA-256 of the canonical Git common-directory path. Linked worktrees share the same ID and version store. For existing revisions, the runtime can read a missing pointer or version from `<YCoding state directory>/harness/<repo_id>/` and then `<YCoding data directory>/harness/<repo_id>/`. It ignores unscoped harness state.

`FileVersions` stores one JSON file per version plus a `current` pointer. Both a direct version read and a read through `current` reject a stored version if its embedded ID differs from the requested ID or if its parent and harness do not reproduce that ID. A store without a `current` pointer starts at the empty root version; a pointer to a missing version is an error.

`publish(version, expected)` holds a lock shared by publishers to the same store while it compares and updates `current`. It returns `Error::Conflict` if the current ID differs from `expected`, and the engine then reloads the current version. A new version must be a child of `expected` and its ID must match its parent and harness. Rollback uses the same check to point to an already stored version.

## Modes

`Settings.mode` selects how `Engine::prepare` behaves.

| Mode         | Behavior                                                                                                                                  |
| ------------ | ----------------------------------------------------------------------------------------------------------------------------------------- |
| `disabled`   | Engine level: returns the current version and emits a skipped event. Nothing runs and `reflect` records nothing. The session runtime does not install a harness for this mode. |
| `adaptive`   | Runs a baseline and optimizes only when it is insufficient: the outcome is not completed, or the signal count reaches `min_signals`.      |
| `parallel`   | Always optimizes, in one round: up to `steps` candidates are probed and composed together.                                                 |
| `sequential` | Runs up to `max_depth` rounds with one probe in flight at a time. Each round starts from the previous round's composed version. Only the final result is published. |

## Round

[Google Harness²](https://github.com/google-research/harness2) describes task-level Propose–Probe–Compose and a persistent reflection loop. YCoding uses dry-run comparisons for its current task probes. The fixture checks exercise that mechanism and provide no measured task-quality gain. Task adaptation and reflection are separate loops. Every task starts with the ordinary runtime resources and any additive harness guardrail guidance. Prior execution edits are available through evidence and lineage; the task does not inherit them. The task can reuse evidence-backed lessons through the proposal and composition inputs.

1. **Baseline.** `Prober::baseline` runs the task on the base harness and returns an `Execution` (outcome, tokens, latency, signal counts) plus a `Replay` the probes reuse.
2. **Propose.** The proposer receives the task, the base version, the current baseline, recalled lessons with evidence and recent earlier probe results. It can propose separate invariant and domain edits within `steps`. The scope describes where an edit applies. The same authorization ceiling applies to both. The engine drops candidates beyond the limit, candidates for another base, duplicates and empty edits, then recomputes each candidate's harness from its edits.
3. **Authorize.** Every candidate edit is checked against the `Ceiling` before it is probed (see below). A candidate with any rejected edit is dropped whole.
4. **Probe.** In `sequential` mode, the engine waits for each probe to finish before starting the next. In `parallel` mode and when `adaptive` mode runs probes, candidates run in chunks of up to `max_concurrency`. The engine divides the remaining token budget equally among the probes in each chunk. It starts the chunk only if each probe can receive at least one token and latency budget remains. Reported costs count against the budget even when a result is rejected. Tokens add up across probes, and latency adds the slowest probe per chunk. A probe can support keeping its edits only if it completes within its budget and reports the expected candidate ID.
5. **Compose.** `Proposer::compose` selects the edits to keep. The engine keeps an edit only when it appears in a probed candidate, has a contrast with non-empty `better` evidence and a non-empty observation, and passes authorization again against the running harness. The composed harness must also fit `max_items`. Everything else lands in `dropped` with a reason.
6. **Verify and adopt.** The native runtime probes the composed revision on the same task and within the remaining budget. It keeps the revision only if the matched result supports every retained edit and reports no regression for them. The verified edits become a child version published against the repository head read at the start. The task uses its baseline if the first round finds no verified change or another task publishes first. A sequential round receives the preceding round's verified revision and prior probe and composition evidence.

## Authorization

The `Ceiling` describes what a session may change; no edit can exceed it.

- `skills`, `agents`, `plugins` and `scripts` list the keys that may be set or removed in the matching component.
- `max_item_bytes` bounds the content of one item and `max_items` bounds the total item count.
- Guardrail items can be added. They can never be replaced or removed.
- Removing an item that does not exist is invalid.

Harness guardrail items are prompt text. The native tool policy reads `guardrails/*.md` separately and applies it with the standard guardrails and the Session's permission ceiling, with or without Harness². Standard denies and hard reviews remain part of native policy. Custom files are evaluated from the nearest applicable configuration directory to the global directory, in descending priority and then lexical file order within a directory. Neither generated guidance nor an operator grant for prompt bytes can edit or replace this policy.

### Operator approval records

The native preparation path reads `$XDG_STATE_HOME/ycoding/harness/approvals.json`, defaulting to `~/.local/state/ycoding/harness/approvals.json`. A missing file gives no grants. On Unix, the file and its `harness` parent must belong to the effective operator and permit writes by the owner only. The reader rejects a symlink at either entry, malformed records and files larger than 256 KiB. Invalid records stop harness preparation. The repository's versions, adoption journal, experiences and dry-run receipts instead live under `$XDG_DATA_HOME/ycoding/repositories/<repo_id>/harness/`, defaulting to `~/.local/share/ycoding` for the YCoding data directory. A repository's Task display name and the local `tasks/` scratch directory do not determine `<repo_id>`.

The JSON object requires exactly `schemaVersion` (integer `1`), `resources` (array) and `plugins` (array). Supply empty arrays when no records exist. Every digest is a lowercase, 64-character SHA-256 hex string.

| Record | Required fields |
| --- | --- |
| Resource | `repositoryId` (`repo_` plus a digest), `scope` (`user` or `repository`), `path` (relative resource path), `beforeSha256`, `afterSha256` |
| Plugin | `identity` (identifier), `apiVersion` (positive integer), `binarySha256`, `capabilities` (distinct identifiers) |

Resource records bind a repository, scope, relative path and the exact before and after bytes. Recognized record paths are `AGENTS.md`, Markdown files under `prompts/`, `agents/`, `skills/`, and `commands/`, and text files under `prompts/`. The parser rejects traversal and protected policy and approval paths. Plugin records bind an exact binary and capability set. An approval record supplies no confinement. The ordinary process-extension launcher refuses Rust source files. Rust declarations validate inert export names, typed config defaults, revision 6 hook and event names, and optional tool schemas. Load order uses `(load_seq, identity)`. Within one event, callbacks use `(order, load_seq, identity, export)`. Tools are declared separately from callbacks. Unapproved artifacts are refused before launch. On x86-64 Linux, an operator can explicitly run `ycoding-runtime harness plugin-init <identity> <binary>` with Harness² enabled and an exact zero-capability plugin approval. This entry point uses the fixed `init` export argument and accepts a self-contained executable. It stages the verified bytes in a sealed memory file and uses the system Bubblewrap installation to mount only those bytes read-only in an isolated namespace. It clears the environment, applies a restricted syscall policy that denies socket creation and process creation, and bounds execution time. It refuses initialization on platforms or hosts that cannot establish those controls. The native activation layer can route explicitly supplied Rust declarations through the existing event feed, before/after tool hooks, and namespaced tool registry. It registers routes only after confined initialization succeeds. The current adapter accepts zero-capability declarations without config fields or session-context hooks. Event and hook callbacks receive only the JSON event name and cannot change the original event or tool request. Tools receive one JSON value on stdin and return one schema-validated JSON value on stdout. Each dispatch rereads the artifact and operator approval and uses the same sandbox. The production configuration loader does not install Rust routes while native acceptance is outstanding.

The Linux core has a canonical-resource transaction primitive. It takes a shared operator lease, opens the selected config directory using directory descriptors and requires an exact, current resource approval. Repository scope is limited to the repo config catalog's prompts, agents and skills. It exchanges the approved bytes with the original file and retains the displaced bytes for rollback until settlement. If the owner changes the target before rollback, it preserves the owner edit and retains the displaced file for recovery. Harness adoption still publishes session guidance revisions. The transaction fsyncs its scope, relative path, before and after hashes, and settlement outcomes under `repositories/<repo_id>/harness/adoptions/` in the data root. The journal and adjacent recovery filename share a transaction ID. A journal ending at preparation or application requires reconciliation after interruption. On Linux, run `ycoding-runtime harness adopt <user|repository> <resource> <before-file> <after-file>` from the target Git checkout to apply an explicitly approved change. The command requires enabled Harness² and resolves repository identity from the checkout. It prints the committed transaction ID and exits. Use `ycoding-runtime harness rollback <transaction-id> <before-file> <after-file>` with the original payloads to reverse a committed transaction. The rollback verifies the recorded hashes, requires an exact reverse approval, and links its journal to the original transaction.

For a hand-authored candidate, prepare files containing the current and proposed bytes. With Harness² enabled and the exact operator grant in place, run `ycoding-runtime harness validate <user|repository> <resource> <before-file> <after-file>` from the target Git checkout. It checks the same resource policy, grant and current bytes as adoption and prints `valid` on success. It takes no adoption lease and writes no adoption journal. Adoption repeats the checks under its transaction because the operator grant or file can change after validation.

The active built-in role files are `agents/<id>.md`. Shared and model-family templates are under `prompts/` in the same config root. A bound Git Location can also resolve those paths under `repos/<repo_id>/`. Use the [active resource layout](./repository-resources.md) when issuing an adoption approval. Markdown adoption preserves parsed frontmatter, including role and permission configuration, even when the approval matches the proposed bytes. Ambient `AGENTS.md` is plain instruction text. A rollback of an older committed transaction still uses the recorded hashes and requires exact reverse approval.

On Linux, if native instruction policy permits user `AGENTS.md` and the file fits both the instruction and Harness item size limits, the task loop can include it in a dry run and propose a replacement. Baseline and candidate dry runs put the corresponding bytes in the same instruction block. A verified replacement still needs the exact repository, scope, path and byte grant. A valid change records `canonical-awaiting-operator` and leaves the original file in place. This status does not export the proposal bytes. Canonical prompts and role files can use the explicit operator commands with reviewed payloads; the task loop does not propose replacements for them or apply any canonical file unattended.

## Experiences

After the task settles, the reflection loop records scoped lessons from the execution and composition. Later tasks can recall those lessons and revisit their applicability to the new baseline. See [Harness², §§2.2–2.3](https://arxiv.org/html/2610.14224v1#S2.SS2).

`Proposer::reflect` turns a completed task into `Experience` records: a cue, a lesson, evidence, a confidence, the applicability (domains, components, agents) and the harness change it concerns. `Strategy` keeps successes and failures apart and `Basis` keeps observed facts apart from assumptions.

`Engine::reflect` normalizes every record before storing it: empty cues or lessons are discarded, ids become lowercase slugs, confidence is clamped to 0–1, and a success is discarded unless the task completed. In adaptive mode reflection runs only after an adaptation or a task that did not complete.

Evidence comes from the runtime, not from the model. After a run settles, the runner reads the Session records written since the run started and builds an `Evidence` value from them: each settled tool call with its name, call id and result status, the Goal status of the Session or of the Goal that owns it, and the run error. The `Evidence` is reduced to an `Observation` whose durable identity is `obs-` followed by the first 16 hex characters of the SHA-256 of the Session id, the Step count and the evidence references. The same Session, Step count and evidence always produce the same identity.

The reflection input carries these references as an `evidence` array of `{id, kind, excerpt}` objects, in this order: `observation:<id>`, `session:<id>`, `step:<n>`, one `tool:<name>:<call id>:<succeeded|failed>` per settled tool call, `goal:<status>` and `error:<message>`. The model cites supporting references by copying their `id` values; it quotes nothing else.

`Engine::reflect` checks each cited string exactly against the observation's references and keeps only matches, in citation order and without duplicates. An experience with at least one match is `Observed` and stores only the matching references. An experience with no match, including one whose citations are all unknown or invented, or one recorded for an observation without evidence, is `Assumed`: its evidence is empty and its confidence is capped at 0.5. The full reference set is never substituted for a citation.

The native runtime writes experiences under `<YCoding data directory>/repositories/<repo_id>/harness/experience/repository/<repo_id>/`. Recall prefers those records and can fill its remaining slots with matching experiences from the prior workspace memory, ignoring IDs already found in the state store.

Recall returns an experience as `Observed` only when it is not tagged `assumed` and has at least one stored evidence reference. Guidance includes only recalled experiences that are `Observed` with evidence, so an assumed experience never reaches a later Session's guidance. Experiences are stored with `verified: []`; reflection never records verification.

`MemoryExperiences` stores each experience as an `Experience` OKF concept at `experiences/<id>` in a memory scope, using the memory service's experience support, and recalls them with the task text. Recall drops experiences whose applicability names a different agent or no shared domain. Memory requires every experience to cite evidence as a reference, so each evidence string is stored percent-encoded under a `harness://evidence/` resource and decoded on recall; an experience with no evidence is stored with the `harness://assumed` marker, tagged `assumed`, and comes back with empty evidence. The linked change is stored as the version id followed by the percent-encoded edit summaries, truncated to the reference limit.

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

When Harness hooks are installed, the native Session runner commits `session.harness.before.1` before preparation and records `session.harness.after.1` when the run settles. Both records carry `sessionID` and the same opaque `runID`, which is the before record's event ID. The after record also carries `outcome`: `succeeded`, `preparation-failed`, `failed` or `interrupted`. These records are internal to the durable log and do not appear in public Session logs or streams.

`Events::emit` receives an `Event` for each stage: `Baseline` (signal count and whether the harness was judged insufficient), `Proposed`, `Probed` (candidate, outcome, tokens, latency), `Composed` (kept and dropped counts), `Adopted` (version and parent), `RolledBack` and `Reflected`. A `Skipped` detail carries the stage's reason, such as `baseline-sufficient`, `no-candidates` or `verification-failed`. If the proposal helper does not return usable text, the reason is `proposal-unavailable`; text without a JSON `candidates` array yields `proposal-invalid`. In either case the Session runs without Harness guidance, and a successful ordinary run records the paired after event as `preparation-failed`.


### Local paired reports

Run `ycoding-runtime harness report <paired-json-file>` to compare locally recorded or synthetic task pairs. Prepare one row per matched task and supply both outcomes, token counts and latency in milliseconds.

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

The report returns the supplied outcomes and candidate-minus-baseline deltas for each pair. It labels synthetic input as a pipeline fixture and recorded input as observational pairs. Both return `improvementEstablished: false`. Use opaque task labels and comparable metrics from the same task and measurement method. The command takes an explicit file. Native dry runs write report-ready JSON under `<YCoding data directory>/repositories/<repo_id>/harness/comparisons/`. Each file covers one task round and either candidate probing or composition verification. It records an opaque task ID, scoped candidate digests, and the dry-run outcome, estimated token count and elapsed milliseconds for matched baseline and candidate runs. Probe errors, mismatched results and candidates skipped by the scheduler's budget have unpaired entries with no deltas. Unpaired entries also distinguish a sufficient adaptive baseline, an unavailable or malformed proposal reply, and a round with no admitted candidate. A stored `no-candidate` entry from a reporter without these distinctions does not identify the original cause. Reports contain no prompt, summary, command, candidate label or failure text. Historical events without paired metrics cannot establish a measured delta. Dry-run outcomes and resource counts do not establish task-quality improvement.
