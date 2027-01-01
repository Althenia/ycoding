---
type: Interface
title: Session Operations and Durable Events
description: YCoding clients drive Sessions through named v5 operations and observe
  them through durable events, live-only items, snapshots with watermarks and paged
  event logs.
tags:
- v5-operations
- durable-events
- snapshot-watermark
- event-feed
- review-box
sources:
- id: spec-session
  resource: repo:///specs/session.md
- id: spec-restart
  resource: repo:///specs/session-restart-continuation.md
- id: spec-instructions
  resource: repo:///specs/instruction-sync-proposal.md
- id: arch-doc
  resource: repo:///docs/architecture.md
- id: runtime-picker
  resource: repo:///docs/runtime.md#pin-and-unpin
- id: harness-doc
  resource: repo:///docs/harness.md
- id: runtime-remote
  resource: repo:///docs/runtime.md#remote-relay-agent
- id: runtime-forms
  resource: repo:///docs/runtime.md#question-and-form-lifetime
- id: runtime-doc
  resource: repo:///docs/runtime.md#rendering-guarantees
- id: desktop-chat
  resource: repo:///specs/desktop.md#chat-workspace
- id: artifact-ranges
  resource: repo:///docs/runtime.md#transcript-history
- id: meeting-wire
  resource: repo:///specs/wire-operation-inventory.md#meeting-participant
- id: runtime-voice
  resource: repo:///docs/runtime.md#conversational-voice
- id: desktop-attention
  resource: repo:///specs/desktop.md#native-management-contracts
- id: review-wire
  resource: repo:///specs/wire-operation-inventory.md#engineering-review
- id: private-controls
  resource: repo:///specs/wire-operation-inventory.md#additive-frontend-boundary-operations
generated:
  by: agent:ycoding
  at: '2026-12-31T08:29:10+00:00'
verified: []
---

## Operations

Thirteen private `meeting.*` operations use Location scope locally or the runtime-advertised workspace ID and empty query over Remote. `meeting.start` returns the private engineering Session ID without joining. When `capture_source` and `include_mic` are supplied, Start requests host consent. Remote cannot grant it. Only `capture_state` of `flowing` while listening confirms current audio. `meeting.control` with `action: "capture"` reoffers or switches sources on the same meeting; retry keeps the choice. Both require new local consent. A ready meeting can accept Join instead, invalidating the offer. Active capture excludes Join. `meeting.capabilities` carries `meeting.enable`/profile readiness and voice readiness with exact setup-issue text; a Meet link in the normal composer starts a meeting through the agent `meeting` tool. An explicit `meeting.join` requests admission directly from the host through the visible participant, with optional `source` (`"meet-tab"` or `"system-audio"`) and `include_mic` echoed on the in-memory snapshot. `meeting.control` includes `pause`, `resume` and `retry` alongside mute, interrupt, mode and speaking controls. `meeting.list` and `meeting.rename` (and `meeting.intelligence`) resolve the active coordinator or transiently open `meetings.redb`; both participant and capture meetings can be listed, reopened by ID and renamed without restarting capture. Chat-started capture summaries omit the private engineering Session ID; imports can name the authorizing project Session. `meeting.rename` validates titles to 120 characters under a durable receipt. Speech is off by default; deliberate public statements require reviewed text. On `gemini-4-live-translate`, neither a mode change nor a reviewed statement enables playback. Reconnect by snapshot, not by replaying Join, speech or work.[^meeting-wire]

Starting a Meeting does not establish admission. Join checks the prepared connector and explicit credential binding before opening a bot. Google Live Translate requires private mode with speaking off. Pause cannot open a voice socket in the lobby.[^meeting-wire]

`meeting.review` (7011) reads pages of cards or timed evidence, citations and linked work. `meeting.revise` (7012) takes an explicit action and request ID. Card, finding and moment revisions are distinct. The review includes inspected project ranges even without a citation. Bounded patch and shell details belong to the linked input, not later prompts. Removing a meeting preserves independent work. Only `frame` and `clip` accept `preview`, even when false. Request bytes with `preview: true` and the decimal local moment `revision`. A scoped handle alone does not satisfy that request. `MeetingChange.preview` binds the segment and numeric revision to the MIME type, SHA-256, size and at most 16 MiB of binary data. Verify the length and digest against the bytes. The preview travels in one typed result, not a new media stream. `passive-start` selects a single device locally. `passive-stop` names the original project Session and meeting, including from Remote. Keep operations 7000–7010, reserved snapshot fields 19–20 and optional fields 21–25 intact.[^review-wire]

A `previous` work state links to the earlier Session without patch or verification fields. Implementation needs the current draft revision. Only drafting can reuse the pre-draft revision for the same evidence.[^review-wire]

The runtime keeps the finding revision current through implementation admission. The input carries meeting content as quoted data, not skill selections.[^review-wire]

A YCoding client sends `session.prompt` with text, attachments and a delivery of `steer` or `queue`.[^arch-doc] Every YCoding operation other than the runtime's eight HTTP routes is a v5 operation whose descriptor lists the peer roles that may call it.[^arch-doc]

`session.get` reads the prepared Session index without a Location boot. Unavailable service is distinct from Session absence or invalid input, and availability reads have a handler deadline independent of worker liveness.[^spec-session]

The connector’s status control and `session.status` use the same bounded root sets from one published Session index revision. Live request kinds and open reviews determine attention without loading Locations or enumerating idle Sessions.[^arch-doc]

`session.artifact.resolve` and `session.artifact.list` locate files and page directories on the producing runtime. `session.artifact.read` returns revision-bound ranges up to 1 MiB. Task evidence requires recorded ownership and a scoped grant; a managed worktree resolves only while its owning Session’s repository registers it; any other path outside the owning Session’s directory needs the owning Session’s `external_directory` permission; paths in messages grant nothing. Unix traversal refuses symlinks.[^artifact-ranges]

`session.subagent.list` reports the active count for all direct children of the requested parent, not just the current page. Web and Desktop report running shells separately, qualifying incomplete owner coverage or a truncated list without treating missing data as zero.[^spec-session]

`session.subagent.removeFinished` (4135), `cue.profile` (4136) and `session.subagent.control` (4137) require a matching local client. None is a Remote or MCP method. Run controls check the direct parent, child, run and task revision. The page reports waiting, paused, running and failed counts separately. The removal receipt binds the ordered targets and command; `receiptOnly` reconciles a lost reply without a new selection. Profile status reads the bound root Session’s scope without installing anything.[^private-controls][^spec-session]

## Connected Context

Web and Desktop derive native components from versioned records in assistant text and map recorded tool results separately. Component IDs cannot identify real events. Explicit Send checks each selected Session, message, event and frozen source against resident evidence before including its revision and a bounded excerpt as untrusted prompt text. No new operation or authority is involved.[^spec-session][^runtime-doc]

## Admission, Promotion and Consumption

YCoding admission appends `session.input.admitted`, promotion appends `session.input.promoted.1`, and `session.input.consumed` is recorded after the first provider stream event.[^arch-doc]

## Durable and Live-Only Events

YCoding durable outcomes such as `session.tool.called`, `session.tool.success`, `session.tool.failed`, `session.text.ended`, `session.step.ended` and `session.step.failed` are stored in a Session's ordered event log.[^arch-doc] YCoding streaming items such as `session.text.delta`, `session.reasoning.delta`, `session.tool.input.delta` and `session.tool.progress` are live-only and never stored.[^arch-doc] YCoding request-state items such as `permission.asked`, `guardrail.asked` and `question.asked` are also live-only.[^arch-doc] Recall and cue receipts are durable, as `session.recall.recorded` and `session.cue.detected`, and the public Harness² stage events `session.harness.evaluated`, `session.harness.proposed`, `session.harness.probed`, `session.harness.composed`, `session.harness.adopted`, `session.harness.rolled-back` and `session.harness.reflected` are durable and appear in the public log.[^arch-doc][^harness-doc]

## Subscriptions

YCoding event routing has two scopes, `Global` and one Session, and `event.subscribe` starts at the current feed position and replays nothing.[^arch-doc] The YCoding event feed keeps the last 4,096 items (capped at 32 MiB) in a ring, applies the byte limit even to a single item, delivers via per-subscriber item- and byte-bounded queues (4,096 items, 32 MiB) without blocking publishers, uses `subscribe_with_watermark_lossy` on live tracks and `subscribe_durable_only` on `session.log` follow tracks, and pairs with durable-position CQRS consumers (`consumer_cursor` and durable outboxes woken by the feed or store commits, including wakes every 64 `usage_fact` commits for type-filtered consumers; a failed handler retains the failed fact for retry) so background projections lose no facts across crashes.[^arch-doc] When any track or stream queue overflows or cannot encode an item, the runtime ends only that track with `PUBLISH_DONE` `TOO_FAR_BEHIND` or `INTERNAL_ERROR` (or that legacy stream with `StreamEnd`), the connection and every other track or subscription stay open, and the client resynchronizes.[^arch-doc]

## Snapshots and Logs

A YCoding `session.snapshot` defaults to up to 100 projected messages and caps at 200. The runtime can shrink the already-read page, moving the cursor to the oldest retained row, or shorten an oversized row, which `session.message` then reads in parts. Readable text and search offsets exclude private reasoning. A shortened assistant row keeps the answer separate from tool summaries and cannot provide interactive controls or confirm a complete snapshot head. A full record export keeps the original message.[^spec-session] Pages continue across a compaction boundary. Stored skill activations, agent and model changes and visible instruction notices can anchor reads in either direction.[^artifact-ranges] Both preserve the durable watermark and the runtime's `sourceEpoch`.[^spec-session][^arch-doc] YCoding `session.log` reads durable events from the store in pages of 64 locally and 128 through the connector, ends after a `log.synced` record that carries the watermark unless `follow` is set, and the core read ceiling is 512 events per page.[^arch-doc] The YCoding runtime omits `session.profile.bound`, `session.tool.progress`, `session.guardrail.approved`, `session.permission.approved`, `session.question.settled`, `session.usage.recorded`, `session.provider.request.recorded`, `session.harness.before`, `session.harness.after` and the legacy v1 compaction records from `session.log`; current automatic compaction admission carries the input pressure and safe input budget.[^spec-session][^arch-doc] YCoding allocates event sequences without gaps, and pruning can later delete stored events.[^arch-doc]

`session.log.read` returns only the selected Recall, lifecycle, or execution rows in sequence order, with an exclusive continuation cursor and a watermark from the same snapshot. In tracks mode, a reliable event too large for one frame is transferred as bounded pieces of its complete record; clients reassemble it before exposing the event.[^spec-session][^arch-doc]

## Gaps and Reconnect

An accepted browser log keeps one subscription slot but releases its RPC slot. The browser supervises withdrawal independently of the caller and retains correlation for late replies. A queued StreamEnd or transmitted acknowledgement at or beyond the absolute withdrawal deadline retires the owner but cannot turn the timeout into success. The browser binds hydration and cancellation to the current connection and subscription, scheduling the next protocol or pacing deadline rather than polling. Desktop rejects switches while a timed-out native close still owns the connection. A successful late join permits a fresh request but never replays one it rejected.[^arch-doc]

A YCoding gap is a feed overflow, a runtime-reported delivery gap or changed source, or a lost connection. After a gap the client opens a new subscription and reads a fresh snapshot because `event.subscribe` never replays missed items; a sequence skip alone does not prove loss.[^arch-doc]
A YCoding client applies a snapshot and then only the durable events whose sequence is above its watermark, and sequence numbers can skip legitimately after a fork or retention pruning.[^arch-doc]

An inventory-based snapshot binds resident row revisions and byte segments to the source and Session. Its ordered manifest reuses matching rows and transfers missing segments of changed rows. Clients revalidate older coverage rather than treating a head match as proof about a previously loaded page. Ordinary full pages and the newest-page `knownHead` validator remain available.[^spec-session][^arch-doc] Web opens the first retained window directly, even during an older-page read. Find in conversation loads the window around a match and keeps its input focused. Jump to latest cancels an unfinished search.[^runtime-doc] The TUI and Desktop search older active-history pages one prepared cursor at a time while Find has a nonempty query; Find does not read canonical history.[^runtime-doc]

Desktop keeps separate positions for each status filter in the sidebar and switcher until the search changes. Refresh preserves the expanded range and selection. In Focus, scrolling up at the top or pressing Page Up loads earlier messages in place. A failed read can be retried with another pull. A late reply from an earlier visit cannot settle a fresh request for the same cursor. Jump to live follows the newest reply.[^desktop-chat]

Desktop shows a validated snapshot before pending messages and file changes arrive. For service unavailability it retries the same cursor once with a self-contained window of up to 12 messages. If a refresh fails, the last confirmed conversation stays visible with Retry.[^desktop-chat]

The TUI and Desktop wait for selected-Session coverage before recovery reads. Web recovery accepts only a head snapshot fenced to the current connection, selection, and live subscription; inventory signals trigger coalesced watermark probes, not automatic head reloads.[^arch-doc]

On reconnect, a due command list refresh gets the next paced read. If the previous read was in flight, the 1,010 ms gap runs from the disconnect, not from the return of live coverage.[^runtime-picker]

The terminal reloads its Session picker independently from its command list. A failed background command read keeps the last list and retries quietly. A failed directory reload, an explicit read or a disconnection reports its own error. The Shell tab distinguishes a failed read from an empty list and offers `r retry`. A successful older-page retry clears the Side chats error.[^runtime-picker]

The terminal coalesces background progress reads over five seconds. Durable lifecycle transitions, a question for the selected parent and opening the task view bypass that delay. Machine-wide usage changes refresh both cost totals without rereading local diagnostics.[^runtime-picker]

Desktop revalidates the loaded reading range from the newest cursor when a smaller head displaces previously visible rows. A completed job can follow messages newer than the boundary it covers. A replay, pending job or failure is not a new checkpoint.[^desktop-chat][^spec-session]

Recent in the terminal Session library lists each root once, under Pinned, Waiting for action, Running or Recent, in that order. The picker coalesces pending ancestor reads in one refresh and retains the last confirmed rows for any activity group that cannot be confirmed.[^runtime-picker]

Session history retains missing directories without offering them as active workspaces. The remote connector checks recorded ownership for archive, unarchive and removal even when the working directory is gone. Removal of a previously deleted Session acknowledges its deletion marker without repeating the operation; unknown IDs are rejected. On `workspace.list` (ID 5006), `Connector_Workspace` exposes optional `LosslessString branch = 6` for authorized listed roots, and native `project.inventory` (ID 2048, `LOCAL_CLIENT`-only) exposes optional `Project_InventoryEntry.branch` (field `9`). Both use the same Core `DirectoryProbes` staged directory availability and branch observation with no read-time VCS calls and no new roles; missing, stale, unobserved, detached, or unavailable branches and `workspace.list` `sessionsOnly: true` omit `branch`. `workspace.list` runs under existing machine identity with no new Location authority, and `vcs.branch` (ID 3050) uses `LOCATION` scope locally and `SESSION` scope for remote clients and the relay. The runtime chooses the recorded Session Location and refuses a remote directory or workspace override. Web Project cards match the Master’s exact directory and workspace on that machine.[^runtime-remote]

A Web Session link selects its own machine before opening the requested dock. The Sessions panel keeps stale inventory read-only and offers Retry. The YCoding library of Sessions on Web, Desktop, and TUI keeps Recent, Archived, and Removed distinct alongside search and Manage actions (the terminal Session library labels `time.removed` as `Removed` and `time.archived`-only as `Archived`, offering `Archive` and `Remove from workspace`): regular `session.archive` sets `time.archived`, while reversible workspace removal passes optional wire `payload: { removed: true }` (`session_archive_Request.payload` field `2`, no `input` alias; JS high-level `request.input` unchanged; `session.archived.2` optional `removed: true`, `Session.Info.time.removed` field `6`); old peers without `removed` treat it as a regular archive. `session.unarchive` (Undo removal / Restore) clears both timestamps without restarting work, ignoring stale events and keeping existing Session auth scope. Permanent deletion (`session.remove`) is a separate confirmed action that writes a tombstone, always wins, and cannot be undone. After execution settles, the runtime closes only the deleted Session’s shells and terminals across current and retained Location generations. Archiving or removing a Session from the workspace does not close them.[^spec-session] Archive, removal, and restore persist across reload, retry, vanished directories, and reconnect, and invalidate remote inventory after view catch-up even for unopened Sessions. Cancellable background roster reads share the remaining frame budget without delaying admission of active Team reads behind them.[^runtime-remote]

The Web client keeps confirmed workspace and Session rows when an inventory read fails; an inventory service failure does not mark the connected machine offline.[^runtime-remote]

The TUI reads Location Forms by directory and workspace independently of Session decisions. A failed read preserves the last confirmed list read-only, and a successful refresh clears the Forms error without changing Session status.[^runtime-forms]

## Notification Delivery

Only Settings writes the browser-wide `full` or `hidden` preference. Reads never create a cache. An unreadable or malformed choice hides details. Sign-out and account changes cancel pending page alerts. Before showing details for a device push, the browser requires a current signed-in owner and an active matching device within two seconds. A failed check, including an older relay without ownership support, leaves the alert generic.[^runtime-remote]

Web attention sounds default to None. Glass and Felt play once per new enabled in-app notice. Task failed controls System alerts separately from input requests without widening Project filters. The browser defaults to Session title and status. **Hide details** applies to new alerts in the open tab and the service worker, including closed-app push. A failed preference read hides details without removing the click destination.[^runtime-remote]

Desktop attention starts off. Its default **Status only** content omits Session titles. **Title + status** allows only the matching title and fixed status. Only Request access prompts macOS; restoring access applies to new alerts without replaying denied ones.[^desktop-attention]

## Review Box

A new Form under assessment is absent from live lists. Automatic settlement can publish `form.replied` without a preceding `form.created`. A deferred question remains in Review without taking focus from the composer.[^runtime-forms][^spec-session]

YCoding review-box state folds from durable `session.review.deferred.1`, `session.review.decided.1`, `session.review.withdrawn.1` and `session.review.consumed.1` events on the owning Session, with no projection table. An `always` decision also records a mode-bound permission or guardrail grant on the root, scoped to the reviewed command for shell requests.[^spec-session]

With Defer on, the terminal, Web and Desktop keep ordinary items in Review without taking composer focus or delaying unrelated prompts. Web and Desktop wait for a current Defer-off policy before presenting ordinary reviews automatically. Restart recovery remains blocking.[^spec-session]

## Restart

When the managed YCoding server shuts down gracefully it records each Session it was executing in the `time_suspended` timestamp, and startup never resumes a suspended root Session.[^spec-restart]

## Instructions

YCoding stores each instruction hash body once in the machine-local `instruction_blob` table, and an instruction epoch is the span between completed compactions.[^spec-instructions]

## Conversational Voice

Voice uses authenticated tracks outside ordinary operation dispatch. The relay carries media without selecting a Location or gaining provider authority.[^arch-doc] Audition previews may use sentinel `session_id` `"__preview__"` (`preview: true`, `check: false`, no live-control fields) without a Session, resolving voice settings, catalog policy and `live_control_checked()` from trusted global configuration, requiring an exact `options.profile` match when supplied, and skipping Session usage recording.[^runtime-voice]

## Related Concepts

- [Session Execution and Autonomy](./session.md)
- [Session Guardrails](./session-guardrails.md)
- [Durable Background Subagents](./subagents.md)
- [Component Architecture and Ownership](./architecture.md)
- [Cue and Recall](./cue-recall.md)

[^meeting-wire]: repo:///specs/wire-operation-inventory.md#meeting-participant
[^review-wire]: repo:///specs/wire-operation-inventory.md#engineering-review
[^arch-doc]: repo:///docs/architecture.md
[^spec-session]: repo:///specs/session.md
[^artifact-ranges]: repo:///docs/runtime.md#transcript-history
[^private-controls]: repo:///specs/wire-operation-inventory.md#additive-frontend-boundary-operations
[^runtime-doc]: repo:///docs/runtime.md#rendering-guarantees
[^harness-doc]: repo:///docs/harness.md
[^desktop-chat]: repo:///specs/desktop.md#chat-workspace
[^runtime-picker]: repo:///docs/runtime.md#pin-and-unpin
[^runtime-remote]: repo:///docs/runtime.md#remote-relay-agent
[^runtime-forms]: repo:///docs/runtime.md#question-and-form-lifetime
[^desktop-attention]: repo:///specs/desktop.md#native-management-contracts
[^spec-restart]: repo:///specs/session-restart-continuation.md
[^spec-instructions]: repo:///specs/instruction-sync-proposal.md
[^runtime-voice]: repo:///docs/runtime.md#conversational-voice
