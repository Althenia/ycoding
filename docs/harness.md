# Harness²

## Overview

Harness² in YCoding keeps short lessons from failures that the runtime saw in one repository, shows a matching lesson when the same situation comes up again, and measures whether that helped. It lives in `apps/core/src/harness`. It makes no model call before or during a run. After a run that contains a contrast, one helper request drafts at most one lesson.

The name comes from Google Research's Harness² ([repository](https://github.com/google-research/harness2), [paper](https://arxiv.org/abs/2610.14224)). YCoding does not vendor, call or depend on that code, and it does not run that project's propose, probe and compose loop. The research compares candidates with real executions; YCoding instead withholds some matches and compares how often the failure comes back. YCoding makes no claim of benefit before both groups hold 30 matches.

## Flow

1. A tool fails, or a file is read or edited. [Cue & Recall](./cue-retrieval.md) builds the event and asks Harness² for lessons. Harness² counts a returning failure and offers its active lessons, each marked as shown or withheld. Cue & Recall matches them and adds what it shows to the request.
2. The run settles. The runner reads the records written since the run began and looks for a contrast (`harness::signal::detect`).
3. Without a contrast nothing else happens: no request and no event.
4. With a contrast the engine sends one reflection request in the background. The Session is already released, so a slow or hung helper never delays the next message. The request has 60 seconds.
5. The reply is one lesson or none. A lesson is saved in the repository's lesson store and `session.harness.reflected` records its ID.

## Contrasts

The first matching row is used, so a run teaches at most one lesson.

| Contrast | What the runtime saw |
| --- | --- |
| Tool failure later fixed | A tool call failed and a later call of the same tool with another input succeeded. When both inputs name a path, the file names match; when both name a command, the programs match. The program is the first word after any leading `cd … &&`, `NAME=value`, `env` and `export` parts, and a command made only of assignments matches nothing. |
| Denial | A permission or guardrail refused a call. |
| User correction | A user message followed the agent's work, either during the run or after an interrupted or failed run. |
| Reopened rework | A `goal` call opened rework. |
| Failed step later fixed | A Step ended with a provider error or an unusable reply without a tool call, and a later Step succeeded. |

A run that is interrupted or fails is not reflected on by itself. Its records join the next run, so the interrupt and the user's next message are read together. A run whose last Step failed also joins the next run and is never reported as completed. This carried window is held by the running process; a restart drops it.

The reflection request carries the agent name, the kind of contrast, the tool, the error text, the failed input, the later input and the user's or rework's note. Each value is at most 500 characters, and secrets are redacted with the same rules that protect guardrail records. An environment assignment in a command is sent as `NAME=<hidden>`, never with its value, and the failed call's own values are removed from its error text. The helper keeps a lesson only when the error text does not reveal the fix and the fix is a stable flag, file, order or setting of the repository or its tools; a YCoding refusal never teaches a way around it. The helper runs under the Session's agent with every permission denied, on the `decision` helper model, and its usage is recorded under the request source `harness-reflect`. The reply is `{"lesson":null}` or `{"lesson":{"cue":"…","lesson":"…"}}`.

## Lessons

A lesson holds a cue, a text and, when the contrast had them, the tool, the normalized error and the path. Error keys come from the one normalizer that Cue & Recall uses (`resources::recall::event::NormalizedError`), which removes paths, numbers, IDs and times.

| State | Meaning |
| --- | --- |
| `candidate` | Saved once. It is never offered. |
| `active` | The same failure was seen again. It is offered to Cue & Recall. |
| `retired` | Unused for 30 days, or its failure came back in more than half of at least 10 deliveries. A lesson retired for disuse returns when its failure is seen again. |

A lesson that describes an error matches on that error and its tool. A lesson without an error key, from a correction or reopened rework, matches on its path. Because only a seen-again failure activates a lesson, a lesson without an error key stays a candidate until it is saved again with the same cue.

A repeat is counted, not dropped: saving or seeing the same failure again raises the lesson's count. Lessons are shared by every agent and every worktree of one repository.

## Delivery

Cue & Recall owns the event, the matching, the token budget, the added block and the receipt. It shows at most two memories for one event, after the tool results, so earlier request bytes stay unchanged. Harness² adds nothing to a request itself and never changes the system prompt.

For [Meeting engineering review](./meeting-intelligence.md#engineering-review), the host supplies the paths it actually inspected for the current analysis input. The Session runner passes those paths to Cue & Recall as a file-read event. A path mentioned in speech, OCR or a question cannot trigger this event. With Harness² enabled, an eligible active lesson can follow the evidence as a separate, bounded block. The analysis agent has no tools, does not ask a helper to rank lessons and does not send the discussion to Harness² for reflection. The configured Session model performs inference.

Inspect the analysis Session’s [Recall receipts](./cue-retrieval.md#receipts-and-restore), not the prose of a finding, to check delivery. A delivered lesson has a `harness:` source. A withheld match does not send the lesson text, and an abstention alone cannot distinguish a withheld-only selection from a missing match. No inspected paths means no Meeting path cue.

## Proof from use

One match in five is withheld. The draw is made once per Session and lesson. Harness² records delivered and withheld matches separately, and marks a match when the same tool and error fail again in that Session. Only matches that carry a failure are counted. `harness status` reports both groups and states no result before each holds 30 matches.

## Storage

The store is `<YCoding data directory>/repositories/<repo_id>/harness/`, where the repository ID is `repo_` followed by the SHA-256 of the canonical Git common-directory path.

| Path | Contents |
| --- | --- |
| `lessons.json` | Lessons, open matches and counters. Writers hold `lessons.lock` and replace the file atomically, so parallel runs all save. |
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
| `ycoding-runtime harness status` | For every repository store: lessons by state, delivered and withheld matches with returned failures, reflection requests and estimated tokens sent, last save and last error. |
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

The `harness` runtime object turns Harness² on for a Location in a Git repository. It is off when the object is absent, when `enabled` is `false`, or when `mode` is `disabled`. Off means off: no lesson is read or offered, no record is scanned, no provider request is made and no `session.harness.*` event is written. Stored lessons stay on disk. A configuration change applies when the Location is recomposed.

| Field | Type | Default | Meaning |
| --- | --- | --- | --- |
| `harness.enabled` | boolean | `true` when the object is present | Turns Harness² on or off. |
| `harness.mode` | `adaptive` \| `parallel` \| `sequential` \| `disabled` | on | Only `disabled` has an effect: it turns Harness² off. |

`steps`, `max_concurrency`, `max_depth`, `max_tokens`, `max_latency_ms`, `min_signals`, `recall_limit` and `ceiling` from earlier versions are still accepted so that existing configuration files load. They have no effect.

## Events

With Harness² on, the runner commits `session.harness.before.1` when a run starts and `session.harness.after.1` when it settles, with `outcome` `succeeded`, `failed` or `interrupted`. These lifecycle records are durable and excluded from public Session logs and event streams.

`session.harness.reflected.1` is public and durable and lists the IDs of the lessons saved. The `evaluated`, `proposed`, `probed`, `composed`, `adopted` and `rolled-back` events, and the `preparation-failed` outcome, are no longer written. Their schemas remain so that stored history still loads.
