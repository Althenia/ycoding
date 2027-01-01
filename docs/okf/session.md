---
type: Workflow
title: Session Execution and Autonomy
description: A YCoding Session admits prompts durably before execution, drains one
  at a time in the runtime process, and applies independent autonomy modes to permissions,
  guardrails and answers.
tags:
- prompt-admission
- execution-ownership
- autonomy-modes
- goal
- restart-recovery
sources:
- id: runtime-doc
  resource: repo:///docs/runtime.md
- id: arch-doc
  resource: repo:///docs/architecture.md
- id: product-dir
  resource: repo:///docs/product-direction.md
- id: spec-v2
  resource: repo:///specs/session.md
- id: agents
  resource: repo:///AGENTS.md
generated:
  by: agent:ycoding
  at: '2027-01-01T07:18:49+00:00'
verified: []
---


## Durable Admission

Starting without a Meet link requests local consent for the selected source. Remote can only leave an offer pending. Retry and source changes require new consent and keep the same meeting and private Session. Only a fresh `flowing` report while listening confirms host audio.[^runtime-doc] An explicit Meeting owner prompt uses ordinary Session admission, a stable input ID and a Location check. Mixed meeting speech does not authorize work. Leaving does not interrupt the private engineering Session.[^runtime-doc]

[Engineering review](./meeting-intelligence.md) checks the project Session before inspecting files or requesting YMinutes evidence. A passive capture request selects a device on the runtime machine. Stop targets the originating project Session. A recorded media preview belongs to the user’s current selection, not to Session history. Discard partial media after cancellation or disconnect. A confirmed finding can reserve a work Session link before Session creation. Implementation uses a stable input ID. If a reply is lost, inspect the current finding and linked Session before retrying: the two stores do not share a transaction.[^runtime-doc]

A pending selection or submission is not an acknowledgment. Dependent sends wait for the model choice, and a lost reply calls for reconciliation against the originating Session rather than a new input. On Desktop, a queued draft whose referenced answer becomes stale before admission is held unsent in `stale_sends`, restored with its attachments and answer bindings when the composer is empty (or deferred behind a newer draft), and requires an explicit retarget before resending.[^runtime-doc]

On Web, a failed, unavailable, or malformed `session.usageReport` read classifies safe typed failures without raw payloads and retains the prior confirmed total for that Session marked `unavailable`; `unknown_operation` marks the connection unsupported.[^runtime-doc]

YCoding admits a prompt in one store transaction that appends the durable event `session.input.admitted`, inserts the `session_pending` row and inserts a `session_admission_receipt` row before any model work starts.[^arch-doc] Reusing an input ID returns the first admission, and reuse across YCoding Sessions or input kinds is a conflict.[^arch-doc] A YCoding request that sets `resume: false` admits the input without waking execution.[^arch-doc]

With less than 256 MiB free on the Store's volume, admission is refused with `InvalidRequestError` kind `disk-full` and `Not sent: …`; a run already going records what its current Step produced, stops before the next one with `Stopped: …`, and the runtime keeps serving.[^spec-v2]

## Execution Ownership

`Execution::wake` hands a YCoding Session to the run coordinator, which keeps one drain entry per Session ID and pins that Session deterministically onto one `compio` core in `CorePool` by FNV-1a Session-ID hash (`apps/core/src/exec.rs`), so that a second wake for a running Session sets a pending-wake flag while different Sessions drain concurrently across cores.[^arch-doc] YCoding Session execution ownership is process-local, and every runtime that opens a store file takes its lock file so a second runtime cannot open the same store.[^arch-doc]

On Home, the terminal reads one page of up to 50 root Sessions in the current directory and workspace. It shows up to three recent destinations without moving the caret or paging on redraw.[^runtime-doc]

The terminal hides the selected Session and its known descendants from navigation and Project lists once deletion is confirmed. A refusal restores the row. Deleting a Session does not require a live worktree. A deletion command ID identifies the committed root deletion event for retries. Cancellation is signalled before the receipt, but retiring the runner can finish later.[^spec-v2] Committing the deletion also retires that Session's saved interactive scenarios and records a tombstone, so a later event for that Session is rejected rather than recreating it.[^runtime-doc] Web keeps the latest pending settings in separate wire-compatible groups while a request is in flight.[^runtime-doc]

## Saved Scenarios

A saved interactive scenario is durable Session data, not client state. `session.scenario.save` takes a client-generated `scenarioID` and an action of `save`, `fork` or `restore`; a repeated ID with identical content returns the stored entry and appends nothing, and different content answers `ConflictError`. A `save` stores the revision and content the client sends. A `fork` or `restore` copies content and revision from the stored source entry and needs the block's `expectedHead`, so a stale head answers `ConflictError` instead of branching from an outdated view. A block holds at most 24 entries and 16,384 bytes, and a Session at most 256 blocks; exceeding one answers `limit: count` or `limit: bytes`. Each accepted entry is one `session.scenario.saved.1` event, and `session.scenario.list` returns the blocks from one snapshot prefix scan without reading message history. Web and Desktop each apply an acknowledgement only when its entry ID and action match the request, then read the list again on a mismatch, conflict or reconnect.[^spec-v2][^runtime-doc]

## Prompt Delivery and Promotion

YCoding prompts steer by default, and a `queue` input stays pending until its Session would go idle.[^arch-doc] At a Step boundary the YCoding runner promotes every `steer` input plus at most one `queue` input, and promotion inserts the message row and deletes the pending row in the same write.[^arch-doc] YCoding records `session.input.consumed` as a separate fact after the first provider stream event.[^arch-doc]

A directly submitted queued prompt with an advertised edit revision can replace its text in place through `session.pending.edit`. Its identity, order, attachments and original receipt stay fixed. Stale edits and attempts to edit a steered, withdrawn or promoted input fail without another admission.[^runtime-doc][^spec-v2]

## Steps

One YCoding Step is one logical model call with one provider stream call per physical attempt, and every Step that records a start records exactly one end or failure.[^agents]

`session.switchModel` records the requested model and validates availability before activation. Activation waits for the current logical Step, including fallbacks and tool settlement, without interrupting the request or waking an idle Session. Pending decisions can settle on the same connection during a switch or its capacity check without reordering ordinary Session writes. The next Step reads the saved model after selection and context-fit checks settle.[^runtime-doc][^spec-v2]

Every YCoding run ends with visible text after its last tool result, in root and child Sessions, including runs woken by handbacks, progress, TeamView updates or completions while other work is still running. Reasoning, whitespace, commentary and text before a tool call or provider tool result do not count. Unless the request asks for literal punctuation, dots or an ellipsis alone trigger one tool-free correction. Another placeholder fails the Step.[^runtime-doc] A runtime notice such as a finished shell job is admitted first and follows the same wake gates when still pending and un-reverted: it wakes a root Session or a `running` task, and reactivates a `completed` or `supervising` task when no open review blocks resume; a waiting, held, terminal, reverted or review-blocked task is not resumed, and an admit-only notice wakes nothing.[^runtime-doc][^spec-v2]

A silent response, a truncated response, a Responses answer left open with `end_turn: false`, a tool call rejected at the Step limit, a tool finish without a call, repeated malformed tool-call JSON (`tool.input-json`), or a safely recoverable malformed response can start up to three recovery Steps (four attempts total) for the same promoted input, waiting 1 s, 2 s, and 4 s. The first two keep tools with a volatile problem-specific instruction; the third is text-only and asks for an answer based on the available evidence without repeating tool calls. Failed text remains in the transcript but does not become an answer or enter later provider requests. An unsettled draft cannot execute a local tool. If recovery ends with `provider.invalid-output` while an active Goal waits on a child or shell, the failure remains visible and the Goal waits without another steer or a change to its counters.[^runtime-doc][^spec-v2]

Sent recovery guidance, correction notices and failed-hook warnings stay at their original positions in authorized model input, including after restart. A new Project selection has a 32 KiB budget; it does not truncate earlier updates. Compaction and access changes still govern which items remain eligible.[^runtime-doc]

Accidental tool transcripts do not become live or saved answers. Requested literal examples remain text and never execute a tool.[^runtime-doc]

YCoding checks each proposed final answer by rule: a request for JSON only needs one valid JSON value, and a claim that all checks passed needs fresh local shell results for each named check after the latest edit; a printed, skipped or unrelated command cannot clear a failing named check. A requested local file needs current read authority and a regular file at the exact path, not an old write or a symlink. A generic test claim needs a real test receipt, not a build. Specific pass counts need complete test summaries from the latest runs. A successful build does not prove a commit, merge, push, deployment or release. A release lookup must match the tag and show that the release is not a draft. It cannot establish who published it. Correcting the report cannot repeat the action. A file the runner cannot inspect is unverified, not missing. A new user steer supersedes the old draft. A fault gets one more Step, with tools only for permitted missing work; the original draft stays in history without settling as a final answer. A second invalid JSON answer, unsupported test or delivery claim, or false file claim fails instead of retrying again. After a failed tool call, the next request names the likely cause and what to check: unknown effects, repeated calls, missing prerequisites, the environment or a failed assertion.[^runtime-doc]

## Autonomy

A YCoding request for a named Mac window can return `pending` before attachment. On `session.interaction.changed`, a client checks the requesting Session ID and grant generation and waits for `active` before observation. If the same grant pauses during `observe`, the tool returns the pause reason instead of window contents. A one-use confirmation still binds an irreversible action to its exact revision.[^runtime-doc]
`foreground_required` means the window needs attention, not that the user took over. An explicit microphone press can steer an active or paused Mac grant without resuming it. Only one local listener can own the microphone for that grant.[^runtime-doc]

YCoding autonomy holds one mode per category, `permissions`, `guardrails` and `answers`, each `manual`, `approve_for_me` or `auto`, plus root-family `execution` (`sandboxed` default or `full_access`), `defer` and an optional Goal.[^arch-doc] Permissions Auto settles every `ask` request once while preserving Project coordinator denies, configured denies, permission-ceiling denies and native spending.[^runtime-doc][^spec-v2] Guardrails Auto approves every `ask` review regardless of defer while `deny` rules block, and Answers Auto uses a hidden tool-less typed decision route for eligible ordinary questions after valid defaults and unique recommendations, using the asking Session’s model, profile and variant unless `agents.auto.model` overrides them. Unavailable or uncertain results remain unanswered, and settlement rechecks the request and authority.[^arch-doc] Forms with external acknowledgment fields require an explicit reply and are not evaluated by answer helpers.[^runtime-doc] Advisory `decision` judgments in YCoding never count as approval, a user answer or proof of completion.[^agents]

A question-tool Form stays hidden during automatic assessment. A validated answer publishes one reply, not a live request. Uncertainty or failed reply publication preserves the original Form for live input or durable Review. Answers Auto never answers an item already in Review.[^runtime-doc][^spec-v2]

With Defer on, ordinary open reviews do not stop independent Goal work. A child waiting on its exact deferred question stays parked while the parent can proceed. Recovery holds still block. All open reviews block completion and pause no-progress charges.[^runtime-doc]

In the local TUI, the user can set execution once for the current Project roster from the Master Session. The TUI reads `coordination.list` afresh, matches the exact Master Session ID and submits the revision and member count once. It reports effective modes and errors by member without automatic retry. The operation leaves the Master and later joins unaffected and is not available to model tools.[^runtime-doc]

`session_control get` reports suspension, staged revert, archival, pending input, open reviews and effective settings without changing them.[^runtime-doc]

Every Session, including a subagent, can `set`, `update`, `stop` and `clear` its own Goal; a pending `/goal` request refuses these until settled. `update` keeps counters and open rework, replaced objectives appear in the transcript, a child's Goal ends with its task, a Session-set Goal never answers or approves a Manual request, and family reviews block completion.[^runtime-doc]

Desktop routes `/goal <objective>` through the native `session.autonomy.set` request, not prompt admission. Bare `/goal` opens Session policy. Generated text stays a draft until submission, and replacing a Goal requires confirmation.[^runtime-doc]

`/goal` sets a durable YCoding Goal with states `active`, `completed`, `stopped` and `exhausted` and records `accepted` when durably stored; three reports of no progress exhaust it by default, and completion requires verified acceptance criteria (no open rework and a passing `shell` run after the latest edit, write or patch in the family).[^arch-doc] When the Goal helper inherits a YCoding Session model, it follows the running Step’s fallback without changing the saved model.[^runtime-doc] Adaptive Goal steering evaluates live progress evidence (recent tool outcomes, user clarifications, and prior intervention state), returns a structured intervention (`continue`, `verify`, `challenge_assumption`, `change_strategy`, `realign`, `correct`, `reconcile`, or `wait`) labeled as `Goal · <intervention>` in the transcript, and suppresses repeated interventions on unchanged evidence without advancing iteration or no-progress counts until new input, tool outcomes, or state changes arrive.[^runtime-doc]

The TUI sends a text-only `/goal <objective>` through `session.autonomy.set` even when the whole command or a multiline objective is pasted. The expanded objective bypasses prompt admission; a failed submission preserves the draft without replacing newer edits.[^runtime-doc]

The TUI resolves a lost autonomy reply by checking the requested stored settings in a fresh read from the same source and Session, or in a machine-defaults read for a default change. It never replays the uncertain mutation.[^runtime-doc]

## Restart

Shell recovery verifies process ownership and settlement before changing the ledger. Permission failures do not establish exit. Unchanged unresolved shell claims can be rechecked in the background; a retry cannot signal a leaderless group without a verified surviving member. A nonlocal child keeps its question until any prior owner is confirmed absent and the previous execution has settled. An unsettled execution protects its family from automatic deletion. Current macOS records retain fractional start times; older entries have only whole-second precision.[^runtime-doc]

After a restart the YCoding runtime settles interrupted executions as history without replaying provider requests or tool calls; in managed service mode, active root Goals run one goal-decision inspection pass and receive one restart continuation from projected history under the owner-resume gates.[^arch-doc] YCoding startup also wakes a Project member that has eligible admitted input, while other admitted inputs wait for the next wake.[^arch-doc]

## Current Behavior and Proposals

Unmerged branches, working-tree changes, plans and backlog files are not current behavior.[^arch-doc]

## Compaction and Transcript

When a commit becomes visible before skill cache invalidation, YCoding reads committed skill status without caching the result.[^runtime-doc]

In terminal Chat the transcript and decision dock fill the pane left by the index, margins and docked panels. Prompts and replies reflow, while the composer stays centered with one row for live activity. When space permits, the speaker heading shows the recorded reply time once, including for failed or empty answers. Escape closes Find and returns the caret to the composer without moving the transcript or clearing the highlighted match. Web and Desktop Focus show the delivery mark below the user bubble. Both show recorded steps inline and let users toggle Project context in place. Sessions and Changes start closed; Timeline uses Inspector for the selected event. Panel state belongs to the client, not the durable transcript.[^runtime-doc]

YCoding compaction writes a Session checkpoint and summary and is neither memory nor Recall.[^arch-doc] It changes what the model reads and deletes no message: requests start at the summary, while the transcript, search, copy and export keep every original on both sides of its boundary, and no client shows a compaction row.[^runtime-doc][^spec-v2] Messages that a version up to 0.4.6 removed stay removed, and the context page says that earlier ones are gone.[^runtime-doc][^spec-v2]

Automatic compaction has one rule for main chats, subagents and standalone Sessions: from 70% of the input budget one background job per Session aims for 40%, requests that still fit are sent without waiting, and the summary takes effect between two Steps. Only a request that has reached the budget waits.[^spec-v2] A summary model that cannot fit the request or does not answer in time is replaced by a summary made without a model.[^spec-v2] The model can search and read its own Session's earlier text with the `history` action of `session_control`.[^runtime-doc]

Each TUI transcript layout bounds retained row and Markdown data by weight (16 MiB) and count (800 entries), and can retain measured heights without the rendered rows. Messages too large to cache still render.[^runtime-doc] The YCoding TUI opens a Session from a newest-window `session.snapshot`, pages older history with the snapshot cursor back to the first stored message, and discards durable events at or below the watermark.[^agents] A client holds at most 200 messages (16 MiB) around the reader and the newest 100 (8 MiB), with one gap between them that can be read again. Transcript reads use durable prepared display rows and ignore the compaction boundary. Model history and its token budget are separate from the presentation and its transport pages. A segmented refresh revalidates loaded pages against the current cursor chain.[^runtime-doc] A timed-out snapshot gets bounded retries on the existing connection without sending the draft.[^runtime-doc]

A YCoding compaction checkpoint carries bounded excerpts of the first covered user request and up to two recent distinct covered requests into subsequent checkpoints, within the checkpoint size limit. The excerpts are historical context, not newly promoted inputs.[^runtime-doc]

A compaction that is not forced by overflow is not started when compacting through the latest candidate boundary would still leave the pressure-scaled input estimate at or above the hard input cap.[^runtime-doc]

The Web transcript polls running commands once a second. For completed commands, **Show more** expands resident text and **Load more output** fetches another page. A failed or stalled read waits for an explicit retry.[^runtime-doc]

The terminal filters loaded Sessions immediately and runs a search after 120 ms without typing. A background command’s transcript row shows its confirmed outcome. A refused model change displays the runtime’s message; a lost reply leaves the selection unconfirmed.[^runtime-doc]

The YCoding `shell` tool waits in the foreground by default. Explicit background calls return a shell ID and deliver completion to the owning Session. On macOS, Core reads process identities and group memory with `libproc`. Failure to observe a group does not confirm its exit.[^runtime-doc]

YCoding presents a bounded current view of running shell work to the owning agent, including after compaction, and updates that view as work changes.[^runtime-doc]

Visible text streams immediately, then in small batches. Incremental draft checkpoints preserve the verified prefix of an interrupted answer without resuming inference. Compaction checkpoints serve a different purpose.[^runtime-doc]

## Bounded History and retention

A successful page can carry `continuation: paused` for temporary pressure or Step headroom, or `continuation: exhausted` when this request cannot continue. A remaining byte offset is not permission for another read.[^runtime-doc]

`session_control history` reads only authorized text from its own Session. An ordinary request normally shares two fresh lookups and an 8 KiB evidence ceiling (reserving 1 KiB for framing) across Steps, retries and nested calls, admitting up to four total (and at most three broad searches) only for verified exact `next` offsets or one unfinished `before` continuation under normal pressure and remaining headroom. A search fits 2 KiB including framing; an explicit page fits 8 KiB. A reused receipt avoids repeating text. Legacy spend records deny extra broad scans conservatively, a budget stop is not a miss, and opening or inspecting recorded history starts no search.[^runtime-doc]

The idle-family sweep and the finished-child sweep use the same global age cutoff. A managed task protects its family from whole-family deletion. A settled child can expire independently of recent parent activity. Both sweeps verify the backup and recheck eligibility in the deletion transaction.[^runtime-doc]

## Checkouts and Snapshots

The project ID is shared by every checkout of a repository, while a Location's project directory is the checkout that holds it, whether the Location was opened by folder or loaded from its Session. Each checkout therefore keeps its own snapshot repository for Undo and Redo, and instruction discovery reads that checkout.[^runtime-doc]

## Data Directory Housekeeping

Startup and hourly `session::cleanups::Cleanups` maintenance reclaims expired or orphaned `Roots.data` artifacts (`tasks/`, `tasks/decision-follow/`, `shell/`, `tool-output/`, `snapshot/`, `computer-history/`) using `session_retention.days` (default `7`, strict boundary, operator-owned non-symlink containment checks on `ycoding-blocking`), and limits work per pass. Managed Git worktree removal checks linked metadata, tracked content, ignored files, merge ancestry, activity and references outside the writer. Directory leases exclude removal during Location initialization and Session movement through write settlement. Large reference scans resume across passes. Changed versions, uncertain directory identities or more than 512 distinct directory anchors defer removal. If Git reports a failure, the sweep checks the checkout and its metadata before settling the copy record. Non-force removal never prunes unrelated worktree metadata.[^runtime-doc]

## Conversational Voice

An authenticated conversation binds an ordinary bound root Session or active Project Master, client epoch and utterance to a synthetic runtime input. Core rechecks the Project role and pause state in the admission transaction. Voice cannot activate a Project, address a member directly or grant authority. Cancelling one turn does not pause the Project. Repeated proposals reconcile the same receipt; stopping playback or voice does not cancel work. A named cancellation can withdraw that pending input or interrupt its exact active voice turn. A failed wake stays visible on replay while the input remains pending, without a second admission or wake.[^runtime-doc]

## Related Concepts

- [Component Architecture and Ownership](./architecture.md)
- [Session Guardrails](./session-guardrails.md)
- [Durable Background Subagents](./subagents.md)
- [Session Operations and Durable Events](./session-protocol.md)
- [Provider Integration and Cache](./provider-integration.md)
- [Cue and Recall](./cue-recall.md)

## Optional Judgments

The decision report reads prepared counts by workflow, question version and model. A repeated failure or cache event counts once. The report distinguishes recoveries from outstanding failures and preserves the number of labelled Sessions and misses that led to the last policy change. Memory and tool rankings first run in shadow: only observed later use labels a Session for both orders. At least 30 labelled Sessions and a clear paired difference are required for promotion; silence stays unknown. Turning off a ranking for 30 days affects only that combination. A different decision model starts its own trial. A label arriving after the 30-day feedback window cannot change a current comparison. A shared or cached judgment is invalid after an inherited policy revision, even if the old settings return. The runtime admits 128 evaluations including waiters, with 32 active provider evaluations and at most eight per provider. Extra requests fail without queueing a provider call. Discarded or rejected replies retain reported token usage; a joined waiter does not add an attempt.[^runtime-doc]

The runner asks the hidden decision helper only where fixed rules leave a question open, once and for at most 3 seconds: ranking memories, lessons, equal tool search results and optional summary input, naming the cause of three failed commands in a row, reading a mixed request, checking whether image analyses hold the requested detail, and giving a stalled goal one new direction. A missing or unsure answer keeps the usual behavior, and no answer grants permission or runs a tool.[^runtime-doc]

The ranking of models for a subagent is recorded in shadow only, so the child always keeps the model it was launched with.[^runtime-doc]

[^runtime-doc]: repo:///docs/runtime.md
[^arch-doc]: repo:///docs/architecture.md
[^spec-v2]: repo:///specs/session.md
[^agents]: repo:///AGENTS.md
