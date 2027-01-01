# V2 Schema Changelog

Status: **Historical pre-release compatibility ledger.** Older entries retain the names and behavior that were accurate when written; current contracts live in Protocol, Schema, Core, and the indexed specifications.

## 2027-01-01: Revocation outcome on credential removal

- `credential_remove_Result.data` changes from `Empty` to `credential_remove_Result_data` with optional `revocation` (tag 1, `credential_remove_Result_data_revocation`: `revoked` 1, `unconfirmed` 2). Both encode identically when the field is absent, so older peers decode new results and new clients read older results as no revocation. Regenerate the TypeScript bindings and handshake vectors from Protocol.

## 2026-12-24: Retry target on recent incidents

- `ModelIncident_Item.retry` (tag 11, `sessionID`, `requestID`) is optional. `incident.recent` sets it only on a `guardrail-escalated` item whose guardrail request is still pending at read time. A client that does not read it sees the list as before, and an older runtime never sends it.

## 2026-12-22: Auto model selection and subagent run numbers

- `session_switchModel_Request_payload.model` is optional. Omitting it returns the Session to Auto: the pending model intent is closed, the Session keeps no fixed model, the next Step resolves the agent's or the default model, and earlier Steps keep their recorded model. A transition in progress refuses the request as for any selection.
- `session.model.selected` may omit `model`, meaning Auto; `SessionLogItemValue3_data.model` is optional.
- A `session.model.selected` event chosen automatically carries that value in event metadata `ycoding.automaticModel`; a client that does not read it sees an ordinary selection.
- `SessionOrchestration_Task.run` (tag 14) numbers a task's runs from 1. A `Started` change on a terminal task begins the next run. `session.subagent.list`, `message`, `answer`, `cancel` and `resume` report it.
- `session.subagent.cancel` params (`expectedRun`, tag 3) and `SessionSubagentMessage` (`expectedRun`, tag 4) are optional. A value that is not the current run is refused with `ConflictError` before any effect.

## 2026-12-22: Read-only machine update state

- Add `update.get` (operation 3070, machine scope, read, local and enrolled remote callers) returning `Update_Status`: `running`, `installed`, optional `available`, `lastCheckedAt`, `progressPercent`, `waitingForRestart`, `failure`, `rolledBack`. An absent field means no component records that state. It starts no installation or restart.

## 2026-12-22: Family permission requests and request creation time

- Add optional `rootSessionID` and `created` to `Permission_Request` (`Permission_Request`, tags 10 and 11) and `PublicEvent_permission_asked_data` (tags 10 and 11), optional `rootSessionID` to the `permission.replied`, `permission.deferred` and `permission.cancelled` data, optional `created` to `Form_Info` (tag 8), and optional `family` in `session_permission_list_Request_query`. `session.permission.list` returns descendants' requests only with `family: true`. Additive only; an older runtime refuses the query, so clients send it only on a matching contract. Regenerate the TypeScript bindings and handshake vectors from Protocol.

## 2026-12-21: Guardrail decision actor attribution (`decidedBy`)

- Extend `Guardrail.DecidedBy` (`PublicEvent_guardrail_replied_data_decidedBy` and new `Guardrail_DecidedBy` in `protocol/ycoding/v5/session.proto`) with `manual` (2) and `coordinator` (3) alongside `decision-model` (1). Add optional `decidedBy` to durable `session.guardrail.decided.1` (`SessionLogItemValue55_data`, tag 16) and `Guardrail.Status.decisions[]` (`Guardrail_Status_decisionsItem`, tag 12).
- Core records `decidedBy: "manual"` once for client manual replies (including `reject`, atomically with `session.guardrail.approved.1` on `always`), `decidedBy: "decision-model"` for decision-model settlements, and `decidedBy: "coordinator"` alongside `actor: "coordinator"` for coordinator reconsiderations (with legacy `actor: "coordinator"` read fallback when `decidedBy` is absent). Auto-rule settlements, unknown/legacy records without `decidedBy` or `actor: "coordinator"`, cancellations, and unattested Native Dots replies omit `decidedBy`. Additive only. Regenerate the TypeScript bindings and handshake vectors from Protocol.

## 2026-12-21: Remote provider profile kind, status, and refresh failure message

- Add optional `kind` (`Connector_AuthInfo_profilesItem_kind`: `oauth` | `key`, tag 3), optional `status` (`Connector_AuthInfo_profilesItem_status`: `connected` | `expired` | `refresh_failed`, tag 4), and optional `message` (`LosslessString`, tag 5, `utf16_max: 2048`) to `Connector_AuthInfo_profilesItem` (`provider.auth.list`). Servers populate exact known `kind` and `status` without guessing defaults and attach the control-sanitized, 2048-unit-bounded refresh failure `message` only for `refresh_failed` profiles (omitted when blank after sanitization and never populated for non-refresh local diagnostics). Additive only. Regenerate the TypeScript bindings and handshake vectors from Protocol.

## 2026-12-08: Language-server update event

- Add the public ephemeral event `lsp.updated` (PublicEvent tag 155, `PublicEvent_lsp_updated`) with empty data and the Location `Ref`. Core publishes it when a Location's language-server set, health or diagnostics change; clients re-read. Additive only. Regenerate the TypeScript bindings and handshake vectors from Protocol.

## 2026-12-05: Execution modes, YOLO removal, config-only guardrails, durable approvals, and Goal acceptance time

- Add `SessionAutonomy_ExecutionMode` (`sandboxed` | `full_access`), optional `execution` on `SessionAutonomyView` (field 15) and `SessionAutonomyState` (field 13), required `execution` on `SessionAutonomyEffective` (field 14), and `SessionAutonomySetValue9 { execution }` (field 9) on `SessionAutonomySet`. Absent durable `execution` defaults to `sandboxed`.
- Remove `SESSIONAUTONOMY_DECISIONMODE_YOLO` (reserved 2), `AUTONOMYDEFAULTS_MODE_YOLO`, `yoloAcceptedAt`, and `acceptYolo`, and add `SESSIONAUTONOMY_DECISIONMODE_APPROVE_FOR_ME = 4` (`approve_for_me`), `AUTONOMYDEFAULTS_MODE_APPROVE_FOR_ME = 4` (`approve_for_me`), `FORM_ASSESSMENT_MODE_APPROVE_FOR_ME = 4` (`approve_for_me`), `SESSIONLOGITEMVALUE62_DATA_VIA_APPROVE_FOR_ME = 5` (`approve-for-me`), and `FORM_REPLYSOURCEVALUE1_VIA_APPROVE_FOR_ME = 5` (`approve-for-me`). Persisted `yolo` categories decode as `auto`; historical provenance enum values remain decodable.
- Remove `hardReview`/`standard`/`profile` guardrail wire fields (reserved on `Guardrail_Request`, `Guardrail_Status`, and `guardrail_asked_data`), remove `shell_sandbox` and `guardrails.{decide_reviews,decide_hard_reviews,hard_review_expiry_minutes}`, and add `sandbox.{writable_paths,network}`.
- Add optional `execution` (`sandboxed` | `full_access`) to durable `session.guardrail.approved.1` and add private durable `session.permission.approved.1` (`{ sessionID, action, resources, execution? }`) for root-family `always` grants.
- Add optional `SessionAutonomyGoal.accepted` (Protocol field 14, `uint64`, epoch milliseconds, at most 9007199254740991) and the matching `accepted` field in durable goal state. The runtime records it when a goal set or resume commits and keeps it through continuation and iteration updates. Goals stored without it decode unchanged. Regenerate the clients from Protocol.

## 2026-11-27: Record blocked subagent requests

- Add the public durable event `coordination.subagent.request.blocked.1` on the `sessionID` aggregate. Data: `sessionID` (the requesting parent Session), `agent` (the requested agent name, 1 to 256 characters), `reason` (`concurrency-ceiling`, `agent-missing`, `permission-denied`, `project-paused` or `route-unavailable`) and `message` (the runtime's exact refusal text, 1 to 4096 characters). Add `PublicEvent` field 145 `coordination_subagent_request_blocked`. The event is additive; no child Session exists for a blocked request.

## 2026-11-20: Guardrail review recovery and Dot input origin

- `Guardrail.Request` accepts optional `created` (epoch milliseconds of the first ask); this runtime always sets it, and requests from earlier backends decode without it. Add `Guardrail.staleAfterMs` (900 000) and `Guardrail.ClosedReason` (`"cancelled" | "expired"`). `guardrail.cancelled`, `session.guardrail.decided` and `Guardrail.Status.decisions[]` accept optional `reason: ClosedReason`.
- Add `session.guardrail.request.cancel` (`POST /api/session/:sessionID/guardrail/request/:requestID/cancel`, `204`) and `session.guardrail.request.retry` (`POST .../retry`, `200 { data: Guardrail.Request }`), both `404 GuardrailRequestNotFoundError`. Retry re-presents the same pending review. It re-publishes guardrail.asked for the unchanged request (same id, same created) and returns it. It never approves, rejects or settles the review and never runs its command. The review stays pending until a reply, cancel or expiry. Add relay operations `session.guardrail.cancel` and `session.guardrail.retry` with input `{ requestID }` and add both to `Telemetry.Operation`.
- Add `guardrails.hard_review_expiry_minutes` (positive integer, default 1440).
- Add `SessionMessage.DotsInput` (`{ origin: "dots-native", delivery }`), carried as `metadata.dotsInput` on native Dots prompts.
- Regenerate the Promise and Effect clients from Protocol.

## 2026-11-20: Pending input withdrawal and steer

- Add durable `session.input.withdrawn.1` and `session.input.steered.1` (`{ sessionID, inputID }`). Withdrawal deletes the unconsumed user `session_pending` row; steering sets its delivery to `steer`.
- Add `session.pending.remove` (`DELETE /api/session/:sessionID/pending/:messageID`) and `session.pending.steer` (`POST /api/session/:sessionID/pending/:messageID/steer`), both `204`, with `404 PendingInputNotFoundError` and `400 InvalidRequestError` for non-user pending work. Add both to the relay operations and `Telemetry.Operation`.
- Additive only. Regenerate the Promise and Effect clients from Protocol.

## 2026-11-17: Persistent defer and unrestricted YOLO categories

- Autonomy state uses `defer: {}`, updates accept `{ defer: boolean }`, and effective responses expose `deferred: boolean`. Keep-awake family holds expose `deferHold`. User input preserves defer until an explicit toggle.
- Normalize legacy persisted `sleep` markers on read and write only canonical defer state. Historical immutable `sleep_entry` events remain decodable; new reviews use `defer_entry`, and autonomy supersession withdraws stale reviews with reason `autonomy`.
- Resolve managed permissions and answers with YOLO precedence. Permissions and guardrails YOLO allow requests immediately; answers YOLO uses valid evaluator answers or deterministic fallback. UI controls require explicit risk acceptance before enabling YOLO.

## 2026-11-17: Pinned Session filter and waiting attention

- Add optional `pinned` (`true` or `false`) to the `session.list` query. The opaque list cursor carries it. Other values fail with `400`.
- Add optional `waiting: SessionID[]` to the `session.outstanding` response: Sessions whose managed task is `waiting`, with their ancestors. Servers that include this change always populate it; clients decode responses without it.
- Migration `review-pinned-indexes` adds the partial indexes `event_review_type_aggregate_seq_idx` on `event (type, aggregate_id, seq)` for the four review event types and `session_pinned_time_updated_id_idx` on `session (time_updated, id)` for pinned Sessions. It creates indexes only and rewrites no rows.
- Additive only. Regenerate the Promise and Effect clients from Protocol.

## 2026-11-13: Refresh, reconnect, and connection status

- Add optional `status: "connected" | "expired" | "refresh_failed"` and `message` to `Connection.CredentialInfo`. Servers that include this change always populate `status` for stored-credential connections in `integration.list` and `integration.get`; `message` carries the exact refresh failure text only with `refresh_failed`. Environment connections carry no status. Refresh failures live in server memory; no database migration runs.
- Add `Integration.RefreshResult` (`{ status: "refreshed", expires }` or `{ status: "failed", message }`) and the Location-scoped `credential.refresh` operation (`POST /api/credential/:credentialID/refresh`), which forces a token refresh of a stored OAuth credential.
- Add optional `credentialID` to the `integration.oauth.connect` and `integration.connect.key` payloads. It names an existing profile of the same integration whose value is replaced in place, keeping its ID and label, after a successful OAuth settlement or key submission; an unknown or foreign target fails with `400`. Replacement advances the credential's account generation; refresh does not.
- Additive only. Regenerate the Promise and Effect clients from Protocol and Schema.

## 2026-11-05: Report credential connection kind

- Add optional `kind: "oauth" | "key"` to `Connection.CredentialInfo`. Servers that include this change always populate it from the stored credential in `integration.list`, `integration.get`, and the active connection returned to plugins; servers that predate it omit it, and clients decode responses without it. Connections passed to `connection.resolve` may omit `kind` or carry a different value; resolution uses the stored credential. Connection payloads contain no secret fields or values. Regenerate the Promise client types from Schema.

## 2026-10-27: Group provider usage windows

- Add optional non-empty `group` to `ProviderUsage.Window`. The field is additive; windows without it decode and render as before. Regenerate the Promise client types from Schema.

## 2026-10-27: Add received-output speed samples

- Add optional `GenerationSpeedHistory.live` with `requestID`, positive `attempt`, and optional `sample`; add optional `ProviderRequest.Timing.receivedOutput` with positive `estimatedTokens` and `durationNs`. These fields are additive; the final eligible window uses existing timing JSON without a migration.

## 2026-10-25: Persist Project member ownership

- Add optional `owner: { sessionID, title }` to `Coordination.Participant` and the public durable event `coordination.member.owner.changed.1` with Project revision, member identity, optional owner identity, and optional release reason `completed` or `released`.
- Store nullable `coordination_member.owner_session_id` with `ON DELETE SET NULL`. Existing members remain unowned. Fresh and upgraded schemas preserve the same constraints and indexes.
- Generate role instructions and control scope from recorded ownership. Add native `project inspect`, `assign`, and `release` actions without changing owner-authenticated HTTP operation shapes.

## 2026-10-25: Retain text delivery boundaries in transcript projections

- Add optional `time: { created, completed? }` and `breaks: { offset, after }[]` to `Session.Message.Assistant.Text`, and optional `breaks` to `session.text.ended.1`.
- Preserve one canonical text value. Delivery offsets use UTF-16 indices and identify the intervening transcript message; timestamps use existing text events. Historical payloads remain valid without timing or boundaries.
- Regenerate the Promise client types from Protocol and Schema.

## 2026-10-24: Carry Project escalation reasons on native requests

- Add `Coordination.EscalationReason { sessionID, reason }` (reason 1–500 characters) and `Coordination.Escalation { reasons }` (1–4 entries).
- Add optional `coordinationEscalation` to `Permission.Request`, `Guardrail.Request`, `Form.Info`, and the review-box `permission`, `guardrail`, and `form` payloads, including `session.review.deferred.1`.
- Add the public ephemeral event `coordination.request.escalated` with `{ sessionID, rootSessionID?, kind, requestID, coordinationEscalation }`.
- Additive; stored events and rows are unchanged, payloads without the field decode as before, and a runtime that predates it omits the field and event. Regenerate Promise and Effect clients from Protocol and Schema.

## 2026-10-26: Report display and user-activity assertions

- Add optional `display` and `activity` to `KeepAwake.Status`, each `off`, `on`, `unsupported`, or `error`. `display` reports the scoped display/idle inhibitor; `activity` reports native user-activity declaration success and cleanup. Neither field reports an unlocked screen or proves automatic-lock prevention. Absent values are unreported.
- Keep `state` as the idle inhibitor status and preserve manual preference, sleeping-family holds, lid ownership, and system-sleep control.

## 2026-10-21: Report system sleep hold in keep-awake status

- Add optional `system` to `KeepAwake.Status`: `off`, `on`, `held`, `setup`, `unsupported`, or `error`. It reports the root `pmset` system-sleep hold that accompanies effective keep-awake on macOS; `held` mirrors lid `held` for a non-owning process and `setup` means the one-time sudoers rule is absent.
- Additive; a runtime that predates the field omits it and clients treat omission as unreported.

## 2026-10-17: Remove queued shell commands

- Remove `queued` from `Shell.Status`, `Shell.Info.queuePosition`, `Shell.Time.queued`, and the queue-only ephemeral `shell.updated` event.
- Remove `shell_queue` configuration and the shell tool's `channel` input. Shell commands start after permission and family-cap checks; foreground and background execution retain timeout and memory-limit behavior.
- `shell.list` lists running shells. Terminal shell metadata and captured output remain accessible by ID until removal.

Compatibility:

- Shell queue state is ephemeral and has no durable Session migration. Clients must use the current shell status contract and omit the removed configuration and tool input. Regenerate Promise and Effect clients from Protocol and Schema.

## 2026-10-17: Report lost background results separately

- Add optional `lost: string[]` to `RemoteStatus`, the `session.status` response, and classified list `status` snapshots: unique root Session IDs (at most 500) whose only attention is a lost background-work result. It is a subset of `attention` and disjoint from `failed`; a root with an open permission, Form, or review is omitted.
- Add `lost` to `RemoteAlertDetail.need`.
- Additive; a runtime that predates the field omits it and clients treat omission as none.

## 2026-10-17: Three YOLO levels and Session-local auto-answer

- YOLO accepts levels 0–2 (Ask first, Allow tools, Tools + reviews). A stored level 3 migrates once to 2; new requests above 2 fail validation. Goals grant no permission, answer, or review authority.
- Replace the `auto_answer` configuration key with a durable per-Session auto-answer toggle, default off, independent of YOLO, goals, and sleep, with no family propagation. `guardrails.decide_reviews` and `guardrails.decide_hard_reviews` retain their model-review gates.

## 2026-10-16: Require explicit automation opt-in

- Add `auto_answer` and `guardrails.decide_reviews`, both default false. Automatic question, form and child-question answers require the first; model standard-match verification and guardrail grading require the second. YOLO permission and awake ordinary-review approvals remain separate. `guardrails.decide_hard_reviews` retains its narrower grading control.
- Add review reason `disabled` for sleeping requests deferred without an automatic decision. Existing review records retain their reasons.

## 2026-10-16: Recover managed child tasks after restart

- Add `recovery` review items (reason `restart`) and the human decision `{ kind: "recovery", choice: "continue" | "stop" }` on `session.review.decide`. A stopped child exposes `stoppedRecovery.itemID` on task reads; the same item accepts one later human `continue`, and every other repeated decision returns 409.
- Managed startup recovers managed child tasks whose owner died: it starts one new Step from projected history, completes a child whose final Step already ended with text, or waits for a human decision when dispatched tools have unknown effects. Other startups mark such tasks `lost`.

Compatibility:

- Additive; root Sessions are never resumed and no provider attempt or tool call is replayed. Clients are regenerated from the owning command.

## 2026-10-16: Add model incidents

- Add `ModelIncident` (`@ycoding-ai/schema/model-incident`): ascending `inc_` ID, closed `Kind` (`fallback`, `guardrail-escalated`, `guardrail-rejected`), `DecidedBy` (`decision-model`, `human`), `Group` (`model`, `agent`), `ReportRow`, `Report { rows, groups }`, `Item`, `Recent`, and `Guidance { text?, clearedAt?, enabled }`.
- Add local operations `GET /api/incident/report`, `GET /api/incident/recent`, `GET /api/incident/guidance` (`incident.guidance.get`), and `DELETE /api/incident/guidance` (`incident.guidance.clear`). Only the guidance routes accept `location`.
- Add remote operations `incident.report`, `incident.recent`, `incident.guidance`, and `incident.guidance.clear`.
- Add `analytics_retention.incident_days` and the `model-guidance` built-in instruction name.

Compatibility:

- The schemas, routes, operations, and configuration are additive and require no stored-data migration beyond the new tables. Clients are regenerated from the owning command.

## 2026-10-16: Grade review alternatives and simplify autonomy

- Choice questions accept optional Boolean `grade`, default false. Graded answers have null answer/choice/score, answer-level confidence 0, and exactly one `{ choice, confidence, evidence }` per supplied typed choice; evidence is non-whitespace and at most 500 characters. Single-pick and refusal answers omit grades.
- Add `approve_all` to `Guardrail.DecisionChoice` and add `Guardrail.Grade`. Optional `grades` accompany durable decided/escalated events, pending escalation, Status outcomes, and guardrail review-box items. Evidence is redacted before persistence. Decided and Status replies accept `always` for model-approved ordinary reviews.
- Autonomy state exposes only optional `sleep: {}` for family sleep. Autonomy updates accept `sleep: boolean`; review delegation has no autonomy toggle. Stored `guardrailDecision` and `sleep.priorGuardrailDecision` decode with those fields ignored, without a migration.
- `guardrails.decide_hard_reviews` is Boolean, default true. Generated clients reflect the current Protocol and Schema contracts.

## 2026-10-16: Add Model Fallback Switches

- Add public durable `session.step.rerouted.1` (`SessionEvent.Step.Rerouted`) with `{ sessionID, assistantMessageID, model, error }`.
- Add optional `Session.Message.Assistant.reroutes`, an ordered array of `Session.Message.Assistant.Reroute` `{ from, model, error }` folded from those events.
- Add optional configuration `model_fallbacks`: a record from `provider/model` to at most three distinct model selectors.

Compatibility:

- The event, message field, and configuration key are additive, preserve existing payloads, and require no stored-data migration. Clients are regenerated from the owning command.

## 2026-10-15: Add Guardrail Decision Escalation

- Add `escalate` to `Guardrail.DecisionChoice`; keep human `Guardrail.Reply` unchanged.
- Add optional `Guardrail.Request.escalation` with optional helper choice and confidence for a review handed to a human.
- Add public durable `session.guardrail.escalated.1` with reviewed Session ID, request ID, and available helper choice/confidence. Its System-message projection supplies chronological transcript history; pending human requests remain process-local.

Compatibility:

- These fields, literal, and event are additive, preserve existing payloads, and require no stored-data migration. Clients are regenerated from the owning command.

## 2026-10-15: Add Causal Usage Attribution

- Add trusted optional `{ sessionID, inputID }` references: `causedBy` on `session.input.admitted`, and `usageAnchor` on `session.provider.request.recorded`, the launched variant of `session.task.updated`, and `session.compaction.admitted`.
- Add nullable JSON-text `usage_anchor` columns to `session_provider_request`, `session_task`, and `session_compaction_job` in one additive migration. The migration also creates and backfills `usage_analytics_request` from retained ledger records with their Session's current historical Location and adds the private nullable Session `usage_pruned_through` cutoff for permanent accounting gaps. References have no dependency on a surviving transcript message.
- Extend usage report dimensions and measured generation-rate populations, cost completeness, bounded prompt/task reads, and read-only local consumption/quota forecasts. See [provider usage](./provider-usage.md).

Compatibility:

- Existing payloads remain decodable with unchanged event types and versions. Historical attribution is evidence-only: no rewrite, backfill, new cost/token rollup, or quota-history table. Attribution references never enter model-visible content or cache namespaces. Existing `group=model` keys and meanings are preserved.
- Analytics have no Session foreign key and retain request-date facts independently of Session deletion or movement. Global-only positive-integer settings control Session records (`session_retention.records_days`, default 7), usage facts (`analytics_retention.usage_days`, default 30) and latency (`analytics_retention.latency_days`, default 30); sweeps read current values and retain the exact boundary. Record cleanup skips executing Sessions. Reads select exactly one source by scope.

## 2026-10-15: Make Tool Progress Live-Only

- `session.tool.progress` (`SessionEvent.Tool.Progress`) changes from durable version 1 to an ephemeral event with the same `{ sessionID, assistantMessageID, callID, structured, content }` data. It is published on the live stream only, carries no `durable` envelope, leaves the durable manifest and `Session.Event.PublicDurable` union, and no longer appears in `session.log`.
- The projector no longer applies tool progress to running tool parts; a tool that fails after progress records empty `structured` and `content` in its error state.

Compatibility:

- Stored `session.tool.progress.1` rows are skipped by durable readers and deleted by history pruning. Promise and Effect clients are regenerated; consumers must not expect a durable sequence on tool progress.

## 2026-10-14: Add Queued Shell Commands

- Add `queued` to `Shell.Status`, optional 1-based `Shell.Info.queuePosition`, and optional `Shell.Time.queued` (enqueue time of a queue-channel command once it starts).
- Add the ephemeral `shell.updated` event carrying `{ info: Shell.Info }` for a queue-position change and the transition from `queued` to `running`.
- `shell.list` lists queued and running shells. Add the `shell_queue` configuration object and the shell tool's `channel` input (`normal` or `queue`).

Compatibility:

- The status value, fields, event, and configuration are additive and require no stored-data migration. Promise and Effect clients are regenerated; consumers that switch over `Shell.Status` must handle `queued`.

## 2026-10-11: Add Session Compaction History Read

- Add `SessionCompaction.HistoryJob` (`jobID`, `trigger`, `status`, `created`, optional `metrics` on completed jobs, optional `code` on failed jobs) and `SessionCompaction.History` (`data`, `truncated`, `completedBefore`, `completedCount`, `totalSavedTokens`).
- Add Location-scoped `GET /api/session/:sessionID/compaction` (`session.compaction.list`), returning `SessionCompaction.History` and failing with `SessionNotFoundError` for an unknown Session.

Compatibility:

- The shapes and operation are additive and read-only, require no stored-data migration, and use the regenerated Promise and Effect clients.

## 2026-10-10: Add Consent-Gated Local Telemetry

- Add `Telemetry.NoticeVersion`, `CurrentNoticeVersion`, `Consent`, `ConsentState`, `ConsentInput`, `ClientSample`, and HTTP 403 `TelemetryDisabled`. Machine-global consent defaults to undecided/off and persists in the single-row `telemetry_consent` table.
- Add authenticated `telemetry.consent.get` and `telemetry.consent.set` at `/api/server/telemetry/consent`. Existing `telemetry.append` at `/api/server/web-latency` requires enabled consent; sample retention is 30 days and 10,000 rows.
- Add optional non-negative integer `firstOutputMs`, `totalMs`, and `retryWaitMs` to `ProviderRequest.Timing`, gated at recording time. Existing token, cost, and generation timing fields retain their independent recording contract.
- Add optional `ProviderRequest.ReportRow.speed` with field-specific nearest-rank p50/p95 latency, aggregate output tokens per second, and first-output sample count.

Compatibility:

- Optional durable fields preserve decoding of stored events and retain `session.provider.request.recorded.1`; no event rewrite or version bump is required. The generated database migration adds only the consent table. Promise and Effect clients are regenerated from the assembled `HttpApi`; OpenAPI is derived from Protocol.

## 2026-09-30: Add Server-Owned Keep Awake

- Add `KeepAwake.Status` with `state` (`off`, `on`, `unsupported`, or `error`) and an optional message of at most 200 characters.
- Add authenticated `GET /api/keep-awake` and `PUT /api/keep-awake` with payload `{ enabled: boolean }`, both returning `{ data: KeepAwake.Status }`.
- Keep the choice in the server process, initially off, without persistence or automatic re-enabling. macOS prevents idle system sleep while enabled; other platforms return `unsupported`. Manual sleep and lid closure remain effective.

Compatibility:

- The shapes and operations are additive, require no stored-data migration, and use the regenerated Promise and Effect clients.

## 2026-09-28: Add Session Generation Speed

- Add `Session.GenerationSpeed` (`model`, positive `tokens`, positive `durationNs`, positive finite `tokensPerSecond`) and `Session.GenerationSpeedHistory` (optional `latest`, `recent` with at most eight samples).
- Add optional `generationSpeed` to `SessionCacheDiagnostics.Info` and the Session snapshot projection.
- Add optional `generatedTokens` and `observedGenerationDurationNs` to `session.provider.request.recorded` timing.

Compatibility:

- The fields are additive and optional; stored events without them remain decodable and keep their durable event version. Promise and Effect client surfaces are regenerated from the assembled `HttpApi`.

## 2026-09-28: Add Server-Owned Remote Connection

- Add `Remote.Status` (`state`: `off`, `connecting`, `on`, or `error`; optional `message`).
- Add `GET /api/remote`, returning `{ data: Remote.Status }` for the machine's remote connection hosted by this server process.
- Add `PUT /api/remote` with payload `{ enabled }`, which persists the machine-global on/off choice, starts or stops the hosted connection, and returns `{ data: Remote.Status }`. Both operations use the normal local Server authorization and are not relay operations.

Compatibility:

- The shapes and operations are additive. Promise and Effect client surfaces are regenerated from the assembled `HttpApi`.

## 2026-09-28: Add Usage Report Time Zones

- Add optional `timeZone` to the usage report input: an IANA time zone of at most 128 characters; an unknown zone is an invalid request. With a zone, hour, day, and month groups use local keys, and local hour keys carry their offset, so a repeated daylight-saving hour forms two groups ordered by instant.

Compatibility:

- The field is additive; omitting it keeps UTC groups. Promise and Effect client surfaces are regenerated from the assembled `HttpApi`.

## 2026-09-27: Add Project Directory Inventory and Forget

- Add `Project.InventoryEntry` (`projectID`, optional `projectName`, `projectWorktree`, `directory`, optional `strategy`, `sessions`, `timeActive`, `available`) and `Project.InventoryAnchor`.
- Add `GET /api/project/inventory` with `limit` (1–200, default 50), `search`, and an opaque `cursor`. It lists every recorded project directory and every Session directory across projects, ordered by project worktree, project ID, and directory; `cursor.next` continues the same search.
- Add `DELETE /api/project/:projectID/directories` with payload `{ directory }` (`204 No Content`). It deletes every Session of that project in the directory, including their child Sessions, and removes the directory record without touching files.

Compatibility:

- The shapes and operations are additive. Promise and Effect client surfaces are regenerated from the assembled `HttpApi`.

## 2026-09-27: Add Provider Refresh

- Add `POST /api/provider/refresh` (Location-scoped, `204 No Content`). It rediscovers the Location's configuration sources, publishes `config.updated`, and reruns provider model discovery; the refreshed catalog is delivered through `catalog.updated`.

Compatibility:

- The operation is additive. The plugin catalog API keeps only `provider.list` and `provider.get`.
- Promise and Effect client surfaces are regenerated from the assembled `HttpApi`.

## 2026-09-22: Add Session Daybreak Access Program Selection

- Add `Model.Daybreak` (`"daybreak_blue" | "daybreak_red"`), the optional advertised `Model.Info.daybreak` list on ordinary catalog model entries, and optional `Session.Info.daybreak` recording the Session's selected program.
- Add durable event `session.daybreak.set` with payload `{ sessionID, daybreak? }`; an absent `daybreak` means off.
- Add `POST /api/session/:sessionID/daybreak` with payload `{ daybreak: "daybreak_blue" | "daybreak_red" | null }`; `null` or omission clears the selection.
- Model lists stay one entry per model: each entry advertising a program through `available_access_programs.cyber` carries its `daybreak` list, and requests carry `access_programs: { cyber: <program> }` only when `session.daybreak` is set, the credential is ChatGPT OAuth on Codex backend routes, and the active model advertises that program in its `daybreak` list; a non-advertising model, API-key credentials, and custom providers omit the field.

Compatibility:

- `Model.Info.daybreak` and `Session.Info.daybreak` are additive optional fields; absent values mean off.
- Programs are advertised through each entry's `daybreak` list instead of sibling `-daybreak-blue` / `-daybreak-red` catalog IDs or separate picker entries. Sessions that stored such a model ID fail model resolution until the user re-selects the base model; no compatibility mapping exists.

## 2026-09-09: Add Session-Owned Selected-Tab Browser Contracts

- Add bounded browser status, pairing, shared-tab, observation, action, capture, and control shapes.
- Add Session-location HTTP operations for status, tabs, pairing start, observe, action, control, stop, and an extension-origin WebSocket bridge.

Compatibility:

- The operations and Schema exports are additive. Existing Session, tool, and provider contracts are unchanged.
- Promise and Effect client surfaces are regenerated from the assembled `HttpApi`.

## 2026-08-25: Expose Compaction Admission Pressure

- Add optional `pressure: { estimatedInputTokens, safeInputTokens }` to current `session.compaction.admitted.2` events and projected compaction messages.
- Capture the exact local estimate and safe input cap for automatic and mandatory admissions. Manual and historical compactions omit pressure because they are threshold-independent or predate the field.
- While a job is pending or running, the TUI labels and displays this durable estimate instead of the previous provider step's context occupancy; provider cache telemetry remains separate and unchanged.

Compatibility:

- The field is additive and optional. Existing durable events and projected messages decode without pressure.
- Promise and Effect client surfaces are regenerated for the additive event and Session message field.

## 2026-08-07: Replace Durable Attachment Payloads With Managed References

- Keep prompt inputs URI-shaped while replacing durable `Prompt.FileAttachment.data` and `.source` with `content: { type: "managed", digest, bytes, path }`.
- Store admitted bytes once below the global data directory by SHA-256. Enforce the exact opaque reference grammar, derived-path containment, regular-file and no-symlink checks, digest and size integrity, and a 20 MiB limit.
- Materialize supported provider images as transient bytes only during request assembly. Represent every non-provider image, including PDF, XLS, XLSX, and SVG, as model-visible metadata with its internally resolved absolute managed path.

Compatibility:

- This is an approved breaking pre-release Schema and generated-client change. Consumers must stop reading durable base64 payloads and source URIs; Promise and Effect clients are regenerated with the managed content shape.
- The idempotent `managed-attachments-v1` application migration rewrites `session.input.admitted.1` events, user `session_pending` rows, and user `session_message` rows. It records its marker in the same transaction as all rewrites only after every legacy payload and preexisting managed reference verifies successfully.

## 2026-08-01: Remove The Session Archive Flag

- Remove `time_archived` from the `session` table, `Session.Info.time.archived` from the public schema, and the projection mapping in `packages/core/src/session/info.ts`.
- `session.list` never exposed an archive filter and continues to return every session; no protocol operation or server handler changes.

Compatibility:

- Migration `20260801114207_drop-session-archived` drops the column. Existing session archive timestamps are permanently deleted; the feature is removed so no consumer reads them. The migration is irreversible and has no `down` step, and it is the intended destructive data change of this removal.
- Promise and Effect client surfaces are regenerated without `archived`.

## 2026-07-31: Preserve OpenAI Responses Assistant Phase

- Add optional `phase: "commentary" | "final_answer"` to projected `SessionMessage.AssistantText` and durable `session.text.started.1` / `session.text.ended.1` payloads.
- Persist OpenAI Responses assistant phases and replay them only when the selected provider/model still matches, preserving the GPT-5.3 Codex-and-later follow-up contract without exposing arbitrary provider metadata or leaking phase across model switches.

Compatibility:

- The fields are additive and optional. Existing durable events and projected messages decode without phase.
- Promise and Effect clients are regenerated for the additive Session message and event fields.

## 2026-08-01: Remove Transcript Archive Paging

- Remove `limit`, `order`, and `cursor` from the public Session message-list operation and remove response cursors and remaining-message counts.
- The operation returns every current projected message in canonical ascending order. The TUI retains that complete transcript while the Session is resident.
- Remove `SessionV2.messageRemainder`; it existed only to describe unloaded archive pages.

Compatibility:

- This is an approved breaking removal. Clients must call the message-list operation without pagination inputs and accept the complete message array.
- Promise and Effect clients are regenerated for the simplified operation.

## 2026-07-30: Add Shell Process-Tree Memory Limits

- Add optional `memoryLimitMb` to public `Shell.CreateInput` and `memory-limit` to `Shell.Status`.
- Add the `shell_memory_limit_mb` configuration default and `memory_limit_mb` model-tool override. Zero means unlimited, and the per-command value takes precedence.
- Supply matching Go and Node runtime hints for finite limits. On POSIX, terminate the detached process group after sampled aggregate resident memory exceeds the limit and report the distinct terminal status.

Compatibility:

- Promise and Effect clients are regenerated for the additive create payload and status value.
- The POSIX sampled ceiling is resource control rather than hard isolation. Windows rejects finite limits until process creation supports race-free Job Object assignment.

## 2026-07-10: Replace Instruction Checkpoints With Value Deltas

- Replace rendered `session.instructions.updated.1` prose with `session.instructions.updated.2 { delta }`, where values are SHA-256 hashes and the literal `"removed"` means removal.
- Add the global `instruction_blob` content-addressed value store and rebuildable per-Session `instruction_state` fold cache. Drop `instruction_checkpoint` and its stored baseline, snapshot, and baseline sequence.
- Add an authoritative parent event sequence to `session.forked.2` so forks derive instruction values from the selected parent prefix rather than copying the parent's latest state.
- Keep removed API entries as hidden source tombstones so the next safe boundary can admit and render a revocation. Reject API entry JSON larger than 8KB with a typed HTTP 413 error.
- Render initial instructions and chronological updates from stored values during request assembly. Instruction update prose is no longer a `session_message` row or compaction input; clients display changed keys from the durable delta.

Compatibility:

- Delete pre-beta `session.instructions.updated.1` events and their event-derived System rows instead of carrying a legacy event schema. The next safe boundary establishes one complete v2 delta.
- Existing forks are assigned the sequence reserved by their original projection and their durable event is rewritten to v2 with that cutoff.
- Blob GC is intentionally deferred. A future sync/export boundary must hydrate referenced blobs on the wire and re-hash them on ingestion.

## 2026-07-09: Make Session Input Storage Pending-Only And Rename It To Session Pending

- Rename the `SessionInput` schema namespace to `SessionPending` and the `session_input` table to `session_pending`.
- Make the table pending-only: promotion consumes the user or synthetic row in the same event transaction that projects the message, and compaction settlement deletes the barrier row. Drop the `promoted_seq` column and the retained `promotedSeq`/`handledSeq` wire fields.
- Add `GET /api/session/:sessionID/pending` (`v2.session.pending.list`) returning durable admitted work not yet visible in projected history, ordered by admission.
- Reconcile exact retry of an already-promoted input against the projected `session_message` row plus the durable `session.input.admitted` event instead of a retained row. A projected message without an admitted event in the aggregate (for example fork-copied history) is conflicting reuse. Reusing a settled compaction ID admits a fresh barrier instead of reconciling; the worst case is one redundant compaction on a retried request.

Compatibility:

- `20260709190621_session_pending_table` drops `session_input` (including consumed ledger rows, any in-flight pending work, and whatever historical index variant the database carried) and creates the empty `session_pending` table. V2 storage is beta; no compatibility or data retention is attempted.
- Durable event names and payloads are unchanged; `session.input.admitted` still records the full admitted message including delivery.
- Promise, Effect, and legacy JavaScript SDK surfaces are regenerated; `SessionInput*` generated schema names become `SessionPending*` while event-derived names keep their `session.input.*` vocabulary.

## 2026-07-05: Rename Session Context Contracts To Instructions

- Rename the System Context algebra to `Instructions`, API-managed `SessionContextEntry` records to `InstructionEntry`, and the session-owned context checkpoint to `InstructionCheckpoint`.
- Rename the tables `session_context_entry` and `session_context_epoch` to `instruction_entry` and `instruction_checkpoint`.
- Rename the durable update event from `session.context.updated` to `session.instructions.updated`; the migration rewrites existing durable event types in place.
- Rename the API-managed entry routes from `/api/session/:sessionID/context-entry` to `/api/session/:sessionID/instructions/entries` and their operation identifiers from `session.context.entry.*` to `session.instructions.entry.*`, keeping bare `session.instructions.*` free for the composed instruction surface.

Compatibility:

- The V2 contracts remain experimental. The renamed tables, event, endpoints, schemas, and generated client names are intentionally breaking changes for beta consumers.
- Existing changelog entries retain the names that were accurate when those changes occurred.
- Behavior is unchanged: this is a vocabulary and contract rename only.

## 2026-07-04: Canonicalize Generated Shell Type Name

- Collapse the legacy JavaScript SDK generator's equivalent `Shell1V2` component into the canonical `ShellV2` contract.

Compatibility:

- The Shell wire shape is unchanged. Generated event and endpoint types now consistently reference `ShellV2`.

## 2026-07-03: Add Execution Lifecycle, Retry, And Structured Session Errors

- Replace live-only `session.execution.settled` and unused `session.retried` with durable v1 `session.execution.started`, `session.execution.succeeded`, `session.execution.failed`, `session.execution.interrupted`, and `session.retry.scheduled` events.
- Add an open `SessionError` wire envelope with dot-cased type values and the browser-safe `FinishReason` contract.
- Project retry state onto the current assistant and classify content-filter finishes as failed steps.
- Reuse one projected assistant across pre-output retry steps; each provider call remains a distinct step and consumes agent allowance.

Compatibility:

- Experimental V2 event, sequence, input, and message-projection rows are reset. Durable event contracts restart at v1.
- `SessionError.type` remains an open string so new error classifications do not require event-version or database migrations. Unknown fields are ignored by older decoders; richer public details require a separate compatibility design.
- Execution lifecycle events are historical observations of one process-local coordinator busy period. Unmatched starts never establish current liveness or recovery work; `/api/session/active` remains the current-process liveness authority.
- Scheduled retries are historical UI state after a crash and never trigger provider recovery.

## 2026-07-03: Require Durable Envelope On Durable Events

- Make the wire `durable` envelope required on durable event definitions.
- Remove the `durable` envelope field from live-only event definitions.

Compatibility:

- No stored event row, database, or runtime publish behavior change; runtime already attaches the envelope only after durable commit/replay.
- Generated clients now model the existing invariant: durable events carry `durable`, live-only events do not.

## 2026-07-03: Declare Event Durability At Definition Level

- Add explicit `Event.durable(...)` and `Event.ephemeral(...)` definition constructors.
- Preserve the existing durable and live-only event classifications while deriving durable inventories from definition metadata instead of hand-maintained lists.

Compatibility:

- No wire payload, stored event row, database, or behavior change.
- Generated clients were regenerated from the unchanged public event schemas.

## 2026-07-02: Rename Session Log Replay Marker

- Rename the replay boundary marker from `log.caught_up` / `EventLog.CaughtUp` to `log.synced` / `EventLog.Synced`.
- Define the marker as a single notification that replay reached the captured aggregate watermark; omit `seq` only when the captured watermark is empty.
- Page durable Session log reads toward the captured watermark before switching to live tailing.

Compatibility:

- The V2 event stream is still experimental. No durable event rows change because replay markers are stream-only and are not stored.
- Generated clients are intentionally regenerated by the audit integrator lane, not by this parallel branch.

## 2026-07-02: Add Default Model Endpoint

- Add `GET /api/model/default` (`v2.model.default`) returning the Location's resolved default model, or `undefined` when no model is available.
- Expose the existing core `Catalog.model.default()` resolution (configured default first, then availability heuristics) over HTTP with regenerated Promise, Effect, and legacy JavaScript client surfaces.

Change:

- Clients that need to pin a full model reference before prompt admission (for example `run --variant` without `--model` on a session with no model) previously had no current API for the default model and fell back to the legacy `/config` read or the first entry of `v2.model.list`, which can diverge from the runner's own default resolution.

Compatibility:

- Purely additive HTTP surface; no durable-event, projection, or database change.
- `v2.model.list` ordering and semantics are unchanged.

## 2026-07-01: Synthetic Message Metadata And Model-Visible Leak Fix

- Add optional `metadata: Record<string, unknown>` to the durable `session.next.synthetic.1` event data so synthetic messages can carry a durable ledger (e.g. lazy-instruction dedup paths).
- Add optional `metadata` to the `SessionV2.synthetic` method and the `POST /api/session/:sessionID/synthetic` HTTP endpoint payload.
- Stop forwarding `SessionMessage.Synthetic.metadata` (inherited from `Base.metadata`) to the provider message in `to-llm-message`. Synthetic metadata is bookkeeping; the model must not see it.

Change:

- Give durable synthetic messages an optional metadata channel so Location-scoped services can stamp durable, model-hidden annotations (e.g. lazy-instruction dedup claims) without depending on `SessionV2`.
- `to-llm-message` no longer includes `metadata` on the lowered synthetic user message. Previously `Base.metadata` was forwarded to the provider for every synthetic message; it is now withheld so the model only sees the synthetic text.

Compatibility:

- The added durable-event field is optional so previously recorded experimental events remain decodable; no durable-event version bump.
- Existing projected synthetic messages decode without `metadata`; the lazy-instruction dedup treats absent metadata as no prior claim.
- No database migration is required.
- Provider-visible behavior changes: the model no longer receives synthetic message metadata. Existing sessions that relied on synthetic metadata being model-visible should move that information into the synthetic text.

## 2026-06-26: Add Finite Session History

- Add `GET /api/session/:sessionID/history` and generated Promise, Effect, and legacy JavaScript client methods.
- Page public durable Session events after an optional exclusive aggregate sequence, with an explicit `hasMore` exhaustion signal.
- Keep aggregate gaps legal, cap pages at 100 events, and preserve the existing durable replay-and-tail `sessions.events()` stream unchanged.
- Add no migration or durable-event version; this is a finite read API over the existing event manifest.

## 2026-06-22: Simplify Session Input Promotion

- Keep `session.next.prompt.admitted.1` as the durable, client-visible record of pending Session input.
- Replace `session.next.prompt.promoted.1` with the existing `session.next.prompted.1` event when input becomes model-visible.
- Preserve the prompt endpoint, admission receipt, idempotency, steer/queue ordering, and atomic user-message projection.
- Reset experimental V2 events, projections, inputs, Context Epochs, and synchronized workspace state while preserving canonical V1 `session`, `message`, and `part` rows.

## 2026-06-22: Reset Unpublished Compaction Event

- Replace the unpublished `session.next.compaction.ended.1` payload with the current checkpoint payload and remove its legacy decoder.
- Reset experimental events, sequences, Session inputs, projected Session messages, Context Epochs, synchronized workspace rows, and Session workspace links.
- Preserve canonical V1 `session`, `message`, and `part` rows.

## 2026-06-22: Make Session Interruption Process-Local

- Remove the unprojected `session.next.interrupt.requested.1` event from the experimental durable Session event union and generated SDK.
- No canonical V1 data requires migration; experimental V2 event history containing the retired event is disposable.

## 2026-06-05: Execute Automatic Session Compaction

- Trigger automatic compaction before provider turns using the complete estimated request and absolute model-aware headroom.
- Preserve the existing structured summary contract and update prior summaries with newly compacted history.
- Store token-bounded recent history as plain serialized text inside the checkpoint instead of replaying provider-native messages.
- Keep compaction starts durable and progress deltas live-only; activate history cutover only from a durable completed summary.
- Store the completed event with the current checkpoint payload containing stable message identity, reason, summary, and recent context.
- Reload the replacement Context Epoch and continue the original pending turn after compaction.
- Preserve full durable history; compaction changes only the active model representation.
- Defer provider-overflow recovery, explicit manual compaction, and deterministic old tool-result pruning.

The entries below record meaningful contract changes from the pre-release V2 rebuild. Mechanical file moves and internal refactors were omitted unless they changed stored data, replay behavior, public HTTP or SDK shapes, or model-facing tool contracts.

## 2026-06-04 Event-Sourced Session Input Cutover

Affected schema:

- `session_input`, `session_message`, `event`, `event_sequence`, and disposable workspace beta storage.
- New synchronized `session.next.prompt.admitted.1` and `session.next.prompt.promoted.1` events.
- Experimental `SessionV2.prompt(...)`, HTTP, and generated SDK admission receipt.

Change:

- Replace inbox-local admission sequence with event-sourced prompt admission and promotion sequences.
- Give projected Session messages stable `msg_*` resource IDs distinct from `evt_*` creator event IDs.
- Give every event that creates a projected transcript resource an explicit `msg_*` resource ID. Assistant steps propagate one `assistantMessageID` through assistant-owned events.
- Reset incompatible unreleased beta event history, derived Session projections, workspace rows, and Session workspace links.

Compatibility:

- The reset preserves canonical V1 `session`, `message`, and `part` rows.
- Existing synchronized workspaces are disposable beta state and are removed by the reset.
- Before starting the new build, discard adapter-managed external workspace resources created by unreleased builds. The SQL migration cannot remove external resources through runtime adapters, and rediscovering retained resources after startup can replay incompatible beta history.
- Exact prompt retries reconcile one stable `msg_*` identity when Session, prompt, and delivery mode match.

## Earlier Branch History

### Replayable Session Event Refinement And Cursor Stream

Affected schema:

- Existing synchronized `session.next.*` event family in `packages/core/src/session/event.ts`.
- Existing projected V2 Session-message union in `packages/core/src/session/message.ts`.
- New explicit durable-event union and internal replay cursor returned by `sessions.events({ sessionID, after? })`.

Change:

- Keep the existing Session lifecycle event family and projected-message union rather than introducing them in this branch.
- Stop synchronizing text deltas, reasoning deltas, and tool-input deltas; keep them explicitly ephemeral.
- Add an explicit durable-event union for replay-safe consumers.
- Add replay-and-tail aggregate cursors backed by durable Session-event sequence.
- Encode synchronized event payloads before writing JSON storage and decode them while replaying so schema transforms remain explicit at the durable boundary.

Reason:

- Embedded Session execution needs a reconnect-safe replay stream over the existing durable log and derived chronological read model.
- Fragment streams are useful to connected renderers but must not advance durable cursors or inflate synchronized storage.

Compatibility:

- The `session.next.*` lifecycle event family predates this branch; this branch refines its experimental V2 durability and replay contracts.
- Durable replay cursors are per-aggregate event sequences; ephemeral deltas are intentionally absent after reconnect.

### Durable Step Settlement Ownership

Affected schema:

- `session.next.step.ended` and `session.next.step.failed` synchronized event version `2`.

Change:

- Bind step settlement to an explicit assistant message ID.

Reason:

- Provider-local call identifiers can repeat across turns.

Compatibility:

- Step settlement uses synchronized event version `2` because the durable payload changed.

### Durable Session Input Inbox

Affected schema:

- New `session_input` table from `20260603141458_session_input_inbox.ts`.
- Updated pending-input index from `20260603160727_jittery_ezekiel_stane.ts`.
- New `SessionInput.Admitted` schema and `Prompted.delivery` field.
- Prompt-admission conflict behavior in `SessionV2.prompt(...)`.

Change:

- Persist admitted prompts before projection with an autoincrement inbox sequence, unique message ID, Session ID, encoded prompt, `steer` or `queue` delivery mode, optional promoted event sequence, and creation time.
- Index pending inputs by Session, promotion state, delivery mode, and admission sequence.

Reason:

- Prompt admission and model-visible promotion must be separate durable operations.
- Steering must promote at safe provider-turn boundaries while queued prompts remain pending in FIFO order until continuation would otherwise end.

Compatibility:

- Database migration creates the inbox table and replaces its first pending index with a delivery-aware index.
- Exact prompt retries are idempotent; reusing a message ID for different input fails.

### Durable Session Projection Order

Affected schema:

- `session_message.seq` from `20260603040000_session_message_projection_order.ts`.
- Session-message and event indexes from `20260603001617_session_message_projection_indexes.ts`, `20260603040000_session_message_projection_order.ts`, and `20260603160727_jittery_ezekiel_stane.ts`.

Change:

- Reset pre-launch Session-message projections and add `session_message.seq` for newly projected synchronized events.
- Add event aggregate-sequence and aggregate-type-sequence indexes.
- Add Session-message sequence, type-sequence, and compatibility timestamp indexes.

Reason:

- Projected history, replay, compaction lookup, and pagination must follow durable aggregate order rather than timestamps or caller-generated IDs.
- Runner and HTTP read paths need covering indexes for their concrete lookup shapes.

Compatibility:

- Pre-launch Session-message projections are disposable because historical versions could write them without durable creator events.
- The migration resets those projections rather than inventing chronology or blocking startup.
- The timestamp compatibility index remains for legacy or transitional query shapes.

### Structured Tool Registry And Canonical Output

Affected schema:

- Core-owned typed tool registry contract.
- Canonical tool output content and structured settlement schemas.
- Canonical tagged tool file sources in `@ycoding-ai/ai`.
- Durable tool called, progress, success, and failure events and projected assistant-tool states.

Change:

- Validate model input against each registered tool's parameter schema.
- Validate handler success against each tool's success schema before optional pure model-output lowering.
- Generate optional tool-definition output JSON Schema from typed success schemas.
- Persist canonical structured output and content for running, completed, and failed tools.
- Represent tool files explicitly as inline data, remote URL, or managed file URI sources rather than one ambiguous URI string.

Reason:

- Embedded tool execution needs one typed boundary between provider calls, local side effects, durable settlement, and replay.

Compatibility:

- These are additive experimental V2 runtime contracts.
- Tool results are durably settled before provider continuation.
- Legacy text, JSON, and inline-media results remain convertible; unresolved URL and file sources must be materialized or explicitly rejected before provider lowering.

### Managed Tool-Output Files

Affected schema:

- New optional managed `outputPath` and `outputPaths` fields on tool results and completed Session tool state.
- Absolute managed output paths accepted by ordinary `read` and `grep` inputs.

Change:

- Spill oversized model-facing tool text into globally unique files under YCoding's shared tool-output directory.
- Include the absolute file path in the bounded preview so ordinary `read`, `grep`, and `bash` operations can inspect it.

Reason:

- Tool results need bounded model context without discarding the full output.
- Filesystem resolution admits only direct generated `tool_*` files from the managed directory, while existing permissions whitelist that directory.

Compatibility:

- Managed output is retained for a bounded period and exposed as a normal host filesystem path.

### Location-Scoped Filesystem Read And Search Contracts

Affected schema:

- Core filesystem read, directory-list, root-resolution, and named-reference inputs.
- `LocationSearch.FilesInput`, `LocationSearch.GrepInput`, and bounded result schemas.
- `read`, `glob`, and `grep` tool parameters and success payloads.

Change:

- Add bounded file reads, paged directory listings, bounded glob results, and bounded grep matches with line previews.
- Allow named project references for read-oriented operations.
- Resolve and pin canonical approved search roots before traversal.
- Exclude hidden path segments from broad V2 glob and grep discovery.

Reason:

- Embedded tools need deterministic bounds and a shared path-containment authority.
- Broad search should not disclose hidden files implicitly.

Compatibility:

- These are additive V2 tool contracts.
- Hidden-file discovery is intentionally narrower than an unconditional ripgrep `--hidden` traversal.

### Location Workspace Identity

Affected schema:

- `Location.Ref.workspaceID`.
- V2 Location HTTP middleware routing.

Change:

- Brand optional Location workspace identity as `WorkspaceV2.ID` instead of an untyped string.
- Preserve nested `location[workspace]` and workspace-header routing inputs while decoding them into the branded identity.

Reason:

- Location-scoped services and embedded routing need one typed workspace identity boundary.

Compatibility:

- Existing workspace strings remain accepted when they satisfy the workspace ID schema.
- Generated OpenAPI reflects the workspace prefix constraint.

### Structured Mutation Authority And File Leaves

Affected schema:

- New `LocationMutation.ResolveInput`, planned target, external-directory authorization, and typed path errors.
- New `write` and exact `edit` tool schemas.
- New internal file-mutation commit service.

Change:

- Resolve relative mutation paths from the active Location.
- Require explicit `external_directory` approval before leaf approval for external paths.
- Keep named references read-oriented and reject them for mutation.
- Revalidate path authority immediately before write mechanics.

Reason:

- Mutation tools need explicit capability escalation and symlink/path-swap checks without pretending path APIs provide a syscall-level sandbox.

Compatibility:

- These are additive V2 mutation contracts.
- Richer V1 fuzzy edit behavior remains intentionally deferred.

### V2 Permission Requests And Saved Rules

Affected schema:

- `PermissionV2.Request`, `AssertInput`, `ReplyInput`, source metadata, tagged errors, and lifecycle events.
- V2 permission list, reply, and saved-rule HTTP routes and generated SDK schemas.

Change:

- Add Location-scoped pending permission requests with `once`, `always`, and `reject` replies.
- Attach optional originating tool message and call IDs.
- Preserve authored ordered rules and saved approvals as separate inputs to evaluation.
- Establish action and resource conventions for `read`, `glob`, `grep`, `edit`, `external_directory`, `bash`, and `webfetch` approvals.

Reason:

- Embedded tool calls need a Core-owned authorization boundary that can suspend and resume through HTTP.

Compatibility:

- These are additive experimental V2 contracts.
- Policy authors should account for canonical resource forms; originating tool source metadata remains optional until every registry call carries its durable assistant owner.

### Initial Core V2 Built-In Tool Schemas

Affected schema:

- `read`, `glob`, `grep`, `write`, exact `edit`, `bash`, and `websearch` model-facing tool contracts.

Change:

- Add Core-owned Location-scoped built-ins with explicit parameter and success schemas.
- Bound bash output and timeout input, search result counts and previews, read sizes, directory pages, and websearch result/context controls.

Reason:

- Embedded runner launch requires a minimal typed tool set without importing legacy application orchestration.

Compatibility:

- These are additive V2 built-ins.
- Richer launch-follow-up leaves such as `apply_patch`, skill loading, task dispatch, and LSP remain separate slices.

### Bash Advisory Warnings

Affected schema:

- Optional `warnings` in the `bash` tool success payload.

Change:

- Return advisory warning strings when best-effort command-argument scanning detects external absolute paths; keep structured external `workdir` approval enforced.

Reason:

- A shell subprocess has host-user filesystem, process, and network authority. Token scanning cannot honestly provide containment.

Compatibility:

- Consumers rendering bash success should tolerate optional warning strings.

### V2 Session HTTP And Generated SDK Contracts

Affected schema:

- V2 Session list, prompt, context, message-list, compact, and wait HTTP routes.
- V2 Location query routing fields.
- Generated OpenAPI and JavaScript SDK schemas.

Change:

- Expose embedded Session creation and read-side behavior over the experimental HTTP API.
- Accept optional prompt admission `id`, `delivery`, and `resume` fields so callers can request idempotency, steering or queue semantics, and durable admission without immediate execution.
- Keep message cursors opaque and preserve configured Location routing through both legacy flat and nested `location[...]` query parameters in the V2 SDK client.

Reason:

- Remote and embedded consumers need one generated contract while Location middleware remains compatible with current server routing.

Compatibility:

- These are experimental V2 routes.
- Prompt admission now returns the admitted user-shaped message and may return a conflict error when one message ID is reused for different input.
- SDK Location GET rewriting preserves existing flat query behavior and adds nested compatibility parameters.

## 2026-06-03: Durable Session Message Pagination

Affected schema:

- Internal `SessionV2.messages()` cursor input.
- Opaque cursor payload returned by `GET /api/session/:sessionID/message`.

Change:

- Remove wall-clock `time` from the message cursor payload.
- Resolve the opaque cursor's projected message `id` to its stored `session_message.seq`.
- Apply page boundaries and ordering with durable per-session `seq` rather than `time_created` plus `id`.

Reason:

- Projected V2 message chronology is defined by synchronized Session-event order.
- Wall-clock timestamps may collide or move backwards, so they are not safe pagination boundaries.
- The list endpoint must agree with replay and context loading, which already order by durable sequence.

Compatibility:

- No database migration is required. `session_message.seq` and its session-scoped index already exist.
- The HTTP cursor remains opaque and existing cursors remain usable because they already carry the projected message `id`; older extra `time` data is ignored while decoding.
- No OpenAPI or generated SDK schema changes are required for this pagination correction.

## 2026-06-03: Public Provider And Model Catalog DTOs

Affected schema:

- Responses from `GET /api/provider`, `GET /api/provider/:providerID`, and `GET /api/model`.
- Generated `ProviderV2PublicInfo` and `ModelV2PublicInfo` SDK schemas.

Change:

- Replace internal catalog response schemas with explicit public DTOs.
- Remove provider request headers and bodies, API settings, custom enablement data, model request overrides, and variant request overrides from public responses.

Reason:

- Internal catalog records may contain credentials or provider-specific request material and must not cross the public HTTP serialization boundary.

Compatibility:

- Public V2 catalog responses intentionally expose fewer fields.
- Internal provider and model schemas remain available to the runtime.

## 2026-06-03: Durable Reasoning And Hosted Tool Replay Metadata

Affected schema:

- Durable `session.next.reasoning.started` and `session.next.reasoning.ended` events.
- Durable `session.next.tool.success` and `session.next.tool.failed` events.
- Projected assistant reasoning and settled tool message state.

Change:

- Add optional reasoning `providerMetadata`.
- Add optional durable tool `result` and project it into settled tool message state.
- Preserve projected tool-call metadata separately from optional settlement-result metadata.
- Replay provider-native reasoning and tool metadata only when the historical assistant model matches the selected continuation model.

Reason:

- Provider continuation requires signed or encrypted reasoning metadata on later turns.
- Provider-executed hosted tool results must survive projection so replay can keep hosted calls and results inline in assistant content.
- Recovery settlement must not erase provider-native call metadata needed to reconstruct a valid continuation request.

Compatibility:

- Added durable-event fields are optional so previously recorded experimental events remain decodable.
- Projected settled tool state gains model-facing result data when available.
- Projected assistant tools gain optional result-side provider metadata; the existing metadata slot remains the backward-compatible call-side slot.
- OpenAI Responses lowers reconstructed provider-executed hosted results to stored item references instead of rejecting assistant history.
- Bedrock Converse signatures, Gemini `thoughtSignature`, and OpenAI-compatible Chat `reasoning_content` now round-trip through canonical continuation parts.

## 2026-06-03: Projected Assistant Ownership And Full-Value Parts

Affected schema:

- Projected assistant text parts.
- Durable text and tool lifecycle boundaries.
- Projected assistant tool ownership.

Change:

- Preserve stable IDs on projected assistant text parts.
- Route durable tool projection updates through explicit owning assistant message IDs rather than provider-local call IDs alone.
- Replay full-value text and tool-input end checkpoints while keeping fragment deltas ephemeral.

Reason:

- Provider-local tool call IDs may repeat across turns.
- Durable projection reconstruction must not depend on ephemeral fragments that disappear after reconnect.

Compatibility:

- Earlier experimental projected assistant rows without stable text IDs are not assumed replay-compatible.
- Current V2 histories reconstruct from durable full-value checkpoints.

## 2026-06-03: Location-Scoped V2 Questions

Affected schema:

- New `QuestionV2.*` domain schemas.
- New `question.v2.asked`, `question.v2.replied`, and `question.v2.rejected` events.
- New question list, reply, and reject HTTP routes and generated SDK schemas.

Change:

- Add schemas for pending requests, question options, ordered answers, and tool ownership metadata.
- Add `GET /api/question/request`.
- Add `POST /api/session/:sessionID/question/request/:requestID/reply`.
- Add `POST /api/session/:sessionID/question/request/:requestID/reject`.

Reason:

- Embedded V2 tool execution needs a Location-owned pending-question service whose suspended replies can be settled through HTTP.

Compatibility:

- These are additive experimental V2 contracts.
- No database migration is required because pending questions are intentionally in-memory Location state.

## 2026-06-03: Added Core V2 Tool Schemas

Affected schema:

- New `question` tool parameters and success payload.
- New `webfetch` tool parameters and success payload.

Change:

- Add a question tool using ordered `QuestionV2.Prompt` values and ordered answer arrays.
- Add an HTTP(S) fetch tool with explicit `text`, `markdown`, and `html` formats, bounded timeout input, and optional managed output resource metadata.

Reason:

- Embedded V2 execution needs Core-owned built-ins rather than imports from legacy application orchestration.
- Explicit schemas keep model-facing definitions, runtime validation, and durable tool settlement aligned.

Compatibility:

- These are additive Location-scoped V2 built-ins.
- No database migration or public HTTP API migration is required.

## 2026-06-03: Conditional File-Mutation Stale Error

Affected schema:

- New internal `FileMutation.StaleContentError` tagged error.

Change:

- Add a typed error carrying the mutation target path when an approved exact edit no longer matches the bytes at commit time.

Reason:

- V2 exact edits must fail rather than stale-clobber a concurrent cooperating write after permission approval.

Compatibility:

- This is an additive internal error contract.
- No database, HTTP, or generated SDK schema changes are required.

## 2026-06-03: Provider Stream Watchdog Policy Deferred

Affected schema:

- No database, durable-event, HTTP, or generated SDK schema changes.
- Internal Session-runner provider-stream policy.

Change:

- Do not impose a universal provider-stream inactivity or absolute timeout.
- Remove the internal timeout error and hardcoded watchdog service.
- Defer provider timeout, retry, watchdog, durable failure-reporting, and drain-chain-release policy to a configurable design slice.

Reason:

- V1 had no universal processor inactivity watchdog.
- Providers and autonomous workloads have different runtime characteristics, so one hardcoded default is premature.

Compatibility:

- No migration or generated artifact regeneration is required.
- Embedded runner callers do not receive a runner-defined provider-stream timeout error.

## 2026-06-03: Keyed Coalescing Durable Tail Signals

Affected schema:

- No database, durable-event, HTTP, or generated SDK schema changes.
- Internal durable aggregate-tail wake delivery only.

Change:

- Replace the process-global unbounded aggregate-ID PubSub with one sliding-capacity-1 dirty signal per active tail and aggregate.
- Subscribe and register the signal before historical SQLite replay, then remove it when the tail closes.
- Re-query durable rows after each dirty edge and advance only by persisted aggregate sequence.

Reason:

- Wake notifications are advisory edges, not durable event payloads.
- Slow consumers should not retain an unbounded number of redundant wake IDs when one SQLite query can recover every committed row after their cursor.
- Per-tail signaling preserves independent cursors for multiple consumers of the same aggregate.

Compatibility:

- No migration, synchronized event version, OpenAPI, or SDK regeneration is required.
- `sessions.events({ sessionID, after? })` remains a replay-and-tail stream of every durable event in aggregate sequence order.

## 2026-06-03: Sequential V2 Apply Patch Tool

Affected schema:

- New Core-owned `apply_patch` model-facing tool parameters and success payload.
- New Core-owned pure patch hunk representation for add, update, and delete operations.

Change:

- Accept `{ patchText: string }` using the `*** Begin Patch` envelope.
- Return ordered applied-operation records carrying `type`, canonical `target`, and permission-facing `resource`.
- Resolve and approve every target before reading approved update/delete contents.
- Preflight update/delete correctness before committing operations sequentially.
- Report already-applied resources explicitly when a later commit fails.

Reason:

- Embedded V2 agents need reviewable multi-file edits without importing legacy application orchestration into Core.
- Sequential semantics are small and honest: they avoid claiming rollback or transactionality that path-based filesystem commits do not provide.

Compatibility:

- This is an additive model-facing V2 tool contract.
- Moves and atomic rollback are deliberately unsupported in the first slice and remain visible follow-ups.
- No database migration, durable-event version, public HTTP, OpenAPI, or generated SDK change is required.

## 2026-06-03: Embedded Local-Tool Recovery Alignment

Affected schema:

- No database, durable-event, HTTP, or generated SDK schema changes.
- Internal runner recovery and permission evaluation behavior only.

Change:

- Evaluate permissions through the default `build` agent when a Session omits an explicit agent, matching provider-turn execution.
- Before assembling a provider request, durably fail local tools still projected as `running` from a previous process with the existing `session.next.tool.failed` shape and `Tool execution interrupted` message.

Reason:

- Agent-less embedded Sessions previously executed as `build` while evaluating an empty permission ruleset, so the first local tool could wait forever for an approval surface the local Discord proof did not expose.
- A process lost while a local tool was running previously left a dangling tool call that made later provider continuation invalid. Recovery must settle the durable projection without replaying an abandoned side effect.

Compatibility:

- No migration, synchronized event version, OpenAPI, or SDK regeneration is required.
- Existing experimental Session databases recover dangling local-tool projections on the next provider attempt.

## 2026-06-03: V2 Skill Tool

Affected schema:

- New Core-owned `skill` model-facing tool parameters and success payload.
- Existing upstream `SkillV2` service remains the single Location-scoped skill registry.

Change:

- Accept `{ name: string }` for one skill selected from the upstream-discovered Location skill list.
- Assert `skill` permission for the selected name.
- Return V1-shaped `<skill_content name="...">` model output with the skill base directory and a bounded sampled supporting-file list.

Compatibility:

- This is an additive model-facing V2 tool contract.
- No database migration, durable-event version, public HTTP, OpenAPI, or generated SDK change is required.

## 2026-06-03: Pre-PR V2 Safety Review

Affected schema:

- V2 OpenAPI request bodies preserve requiredness instead of inheriting legacy optional-body normalization.
- Existing durable tool-failure and replay-owner schemas are reused without version changes.

Change:

- Fence replay envelopes whose aggregate ID differs from the decoded synchronized payload and persist owner claims when replay first adopts an existing unowned aggregate.
- Settle abandoned local and provider-executed tools durably before continuation; hosted failures preserve inline provider-executed replay.
- Give `apply_patch` add hunks create-only semantics, make sequential commits uninterruptible after preflight, and reject malformed patch grammar eagerly.
- Wait for initial plugin boot before materializing the `skill` built-in, discover conventional config-root skill directories, and resolve current skills again during execution.
- Sanitize provider and model public API URLs by stripping credentials, queries, and fragments.
- Keep V1-like `webfetch` network semantics: approve the requested HTTP(S) URL, allow ordinary hostnames, and delegate redirects to the HTTP transport.
- Keep V2 request bodies required in generated OpenAPI and SDK types.

Compatibility:

- No database migration is required.
- Pre-launch `session.next.*` databases remain disposable experimental state rather than compatibility targets; reset experimental V2 data when upgrading across incompatible event-schema iterations.
- V1 returns fetched images as attachments. The first Core V2 typed settlement remains text-only, so V2 continues to reject fetched images and other non-text files until attachment settlement is designed explicitly.

## 2026-06-03: Defer V2 Bash Background Execution

Affected schema:

- Core V2 model-facing `bash` tool parameters and success payload.

Change:

- Remove the optional `background` bash parameter and process-local background settlement shape from the shipped tool.
- Retain the internal `Job` prototype for a later integration slice.

Reason:

- The model has no registered observation or cancellation tool for background bash jobs, and process-local status is not a sufficient remote contract.

Compatibility:

- Foreground V2 bash execution is unchanged.
- Reintroduce background bash only with durable status observation, completion delivery, and explicit cancellation semantics.

## 2026-06-18: Remove Bash Description Input

Affected schema:

- V1 and Core V2 model-facing `bash` tool parameters.

Change:

- Remove the V1 required and V2 optional `description` parameter.
- Derive shell presentation from the command or a generic shell label instead of model-authored description metadata.

Compatibility:

- Existing persisted tool calls may still contain `description`, but new tool definitions no longer expose or require it.
- Shell command execution behavior is unchanged.

## 2026-06-04: Add Durable Session Context Snapshots

Affected schema:

- Add `session_context_epoch` for one active immutable baseline string, structured JSON snapshot, and baseline sequence per Session.

Change:

- Lazily initialize one durable Context Epoch snapshot at the first safe provider-turn boundary.
- Lower its exact baseline string through `LLMRequest.system` for every provider turn in the epoch.
- Reuse the stored baseline verbatim after restart or producer changes instead of resampling privileged initial context.
- Compare later observations against an overwriteable codec-encoded structured snapshot rather than rendered-text hashes.
- Expose admitted chronological context as first-class `system` Session messages while keeping the active baseline in bounded context state.

Compatibility:

- The unpublished Context Epoch schema is consolidated into one database migration; baseline and structured snapshots are operational state rather than synchronized event history.
- Existing experimental V2 Session databases remain disposable across incompatible pre-launch event-schema changes.
- Chronological context updates, replacement epochs after compaction or model switches, project instructions, skills guidance, and plugin transforms remain follow-up slices.

## 2026-06-04: Admit Chronological Session Context Updates

Affected schema:

- Add synchronized `session.next.context.updated.1` Session events containing a durable System-message ID and only exact combined model-visible text.
- Add `session_context_epoch.revision` for transactional structured-snapshot advancement.
- Add the first-class `system` Session message projection for chronological context updates.

Change:

- Reconcile Location-scoped Context Sources at each safe provider-turn boundary using one coherent observation.
- Keep the stored baseline immutable while admitting changed source renderings as chronological `Message.system(...)` history.
- Advance the overwriteable structured snapshot atomically with the rendered System-message event.
- Emit the previously stored model-meaningful removal rendering when a source is removed.
- Reject chronological system updates that would split a local tool call from its result across provider protocols; use wrapped user fallback when Anthropic native system-update placement is unsupported.

Compatibility:

- The synchronized event log retains only text actually shown to the model, not internal structured snapshots.
- Existing experimental V2 Session databases remain disposable across incompatible pre-launch event-schema changes.
- Replacement epochs after compaction or model switches, skills guidance, and plugin-defined context remain follow-up slices.

## 2026-06-04: Replace Session Context Epochs Lazily

Affected schema:

- Add nullable `session_context_epoch.replacement_seq` for idempotent lazy replacement requests.

Change:

- Mark the active Context Epoch for replacement after a model switch or completed compaction projection.
- Persist the triggering aggregate sequence so same-target replay cannot reopen an already-settled replacement.
- Render and overwrite the fresh immutable baseline and structured snapshot lazily at the next safe provider-turn boundary.
- Exclude chronological System messages from earlier epochs when assembling active provider history.

Compatibility:

- Baseline replacement is bounded operational state and does not add permanent synchronized events.
- Existing experimental V2 Session databases remain disposable across incompatible pre-launch event-schema changes.
- Compaction execution, skills guidance, and plugin-defined context remain follow-up slices.

## 2026-06-05: Register Ambient System Context Producers

Affected schema:

- No database schema changes.

Change:

- Replace the Session-specific context loader with a Location-scoped registry of stable-keyed scoped context producers.
- Register environment/date and ambient instruction producers independently, then evaluate producers concurrently in stable contribution-key order.
- Directly discover and read global plus upward project `AGENTS.md` files at each safe provider-turn boundary.
- Preserve admitted instructions across transient scan/read failures and block first-epoch initialization while any context source is unavailable.
- Retry Context Epoch preparation until stable after optimistic revision mismatches.
- Clear the active Context Epoch when a Session moves so the destination initializes a complete baseline before promoting more input.
- Fence Context Epoch initialization against the authoritative Session Location so a concurrent old-Location runner cannot recreate stale privileged context after a move.
- Canonicalize ambient instruction traversal boundaries, honor `YCODING_DISABLE_PROJECT_CONFIG`, and make non-empty aggregate updates explicitly supersede previously loaded instructions.

Compatibility:

- Watcher-backed per-file `Refreshable` instruction observations, configured sources, nested discovery, and plugin-defined context remain follow-up slices.

## 2026-06-05: Admit Selected-Agent Skill Guidance

Affected schema:

- Add `session_context_epoch.agent` so each durable baseline records its owning effective agent.
- No synchronized event, public HTTP API, or generated SDK schema changes.

Change:

- Compose selected-agent, permission-filtered available-skill guidance with Location-wide System Context before Context Epoch admission.
- Keep skill bodies behind the existing permission-checked `skill` tool and remove the unfiltered skill list from its Location-wide definition.
- Stop missing-skill errors from enumerating the unfiltered Location-wide skill catalog.
- Bind local tool authorization and pending permission requests to the provider turn's effective agent.
- Keep absolute skill locations out of available-skill guidance; expose body and location only through the permission-checked `skill` tool.
- Request Context Epoch replacement after an agent switch, dynamically re-observe the effective agent during retries, and fence first-epoch creation against the authoritative effective agent.
- Fence existing-epoch replacement against the authoritative effective agent and block cross-agent provider turns while replacement context is unavailable.
- Group the System Context algebra, registry, and built-ins under `system-context/`; keep source producers and Context Epoch persistence with their owning Skill, instruction, and Session modules; rename projected conversation selection to Session History.
- Add the then-current V1-to-V2 runtime-context parity checklist to `specs/v2/session.md` (later removed with the completed migration plan).

Compatibility:

- Existing Context Epoch rows backfill the default `build` agent and reconcile to another selected agent at the next safe provider-turn boundary.

## 2026-06-22: Simplify Session Context Rebaselining

Affected schema:

- Remove `session_context_epoch.agent`, `session_context_epoch.replacement_seq`, and `session_context_epoch.revision`.
- No synchronized event, public HTTP API, or generated SDK schema changes.

Change:

- Sample the effective agent and model once for each provider turn; selection changes apply to the next turn.
- Preserve the immutable baseline and admit ordinary System Context changes as chronological `ContextUpdated` messages.
- Rebuild the baseline directly after completed compaction instead of maintaining pending replacement state.
- Preserve the old baseline and its effective chronological updates while a post-compaction baseline cannot be rendered completely.
- Rely on the process-local Session execution lane instead of optimistic concurrency state between Context Epoch writers.

Compatibility:

- Existing Context Epoch rows migrate in place by dropping the obsolete selection and pending-replacement columns.
- Model and agent switches no longer discard earlier chronological System Context updates by forcing a new baseline.

## 2026-07-03: Normalize Session Event Names And Envelope Time

- Drop the experimental `session.next.` prefix from current Session event names.
- Rename `agent.switched` to `session.agent.selected`, `model.switched` to `session.model.selected`, and `prompted` to `session.prompt.promoted`; add `session.prompt.admitted` as the durable prompt admission record.
- Add an envelope-level `created` timestamp stored on each event row; payload-level `timestamp` fields are removed.
- Remove projection-only `messageID` fields from selected/message-producing events; projected message IDs derive from the event ID. `revert.committed.messageID` remains, and `forked.messageID` is now `forked.from`.
- Rename `session.moved.subdirectory` to `subpath` and normalize event-related schema identifiers.

Compatibility:

- V2 durable events and projections are experimental and are reset by `20260703090000_reset_v2_event_rename_sweep`; existing V2 event rows, event sequences, projected session messages, and admitted inputs are wiped.
- All renamed durable event types restart at version 1 under their normalized names.
- Generated Promise, Effect, and legacy JavaScript SDK surfaces were regenerated from the normalized schemas.

## 2026-07-03: Restore Session Event Prefix

- Restore the `session.` prefix on current Session event names; the prior rename intended to drop only the `.next.` segment from `session.next.*` names.
- Payloads are unchanged. For example, `step.ended` is now `session.step.ended`, while already-correct names such as `session.moved` and `session.context.updated` are unchanged.

Compatibility:

- Covered by the existing `20260703190000_reset_v2_shell_event_payloads` V2 reset; no additional migration or column change is required.

## 2026-07-03: Align Session Shell Payloads With Shell Service

- Change durable `session.shell.started` to carry `shell: Shell.Info`.
- Change durable `session.shell.ended` to carry the final `shell: Shell.Info` snapshot and structured `output: Shell.Output`.
- Project `SessionMessage.Shell` with the same nested Shell service objects so consumers can render command, exit status, truncation, and paged output consistently.
- Remove the transitional `callID` correlation field from shell events and projected shell messages; shell records now key by `shell.id`.
- Publish `session.shell.started` after the shell process is created so `Shell.Info` reflects the real process. A failed spawn publishes no shell events; the failure surfaces as an error on the shell request itself, so the durable ledger never records a `session.shell.started` without a process that existed.

Compatibility:

- V2 durable events and projections are experimental and are reset by `20260703190000_reset_v2_shell_event_payloads`; existing V2 event rows, event sequences, projected session messages, and admitted inputs are wiped.

## 2026-07-03: Simplify Assistant Fragments And Provider State

- Remove provider block IDs from current Session text and reasoning event payloads and projected content. A Session assistant step allows at most one open fragment of each kind; events carry a Session-assigned kind-specific ordinal so live updates and hydrated projections share the stable `(assistantMessageID, kind, ordinal)` reference. Tool correlation continues to use `callID`.
- Replace nested `providerMetadata` with opaque, provider-un-nested `state` at the Session boundary. Reasoning uses `state`; tool calls use `state`, settlements use `resultState`, and projected tools expose `providerState` and `providerResultState`. Replay re-nests state under the selected provider only for the same successful model.
- Flatten `executed` on tool events and projected tools, and remove the redundant tool name from `session.tool.called` because `session.tool.input.started` owns it.
- Rename `session.revert.committed.messageID` to `to`, paired with `session.forked.from`.
- Publish live-only `session.compaction.delta` events for accepted summary chunks while `session.compaction.ended.1` remains the durable full summary.
- OpenAI Responses closes output text on `response.output_text.done` or its message `response.output_item.done` boundary. Provider documentation and recorded stream shapes show sequential output items, not valid overlapping text or reasoning blocks of the same kind.

Compatibility:

- All changed durable definitions remain version 1. `20260703200000_reset_v2_session_events` performs the single reset for this Session event contract update, wiping experimental V2 events, sequences, projected messages, and admitted inputs.
- Promise, Effect, and legacy JavaScript SDK surfaces are regenerated from the simplified schemas.

## 2026-09-19: Named Provider Profiles

- Add `active: boolean` to `Connection.CredentialInfo`. A stored credential is a named provider profile, and `active` reports whether it is the profile that model requests resolve.
- Add the `credential.activate` Protocol operation (`POST /api/credential/:credentialID/activate`), which makes one stored credential the active profile for its integration.
- `Credential.create` no longer replaces every credential for an integration: it inserts or updates one profile by `(integration, label)` and marks it active. The existing `credential.active` column carries the selection; no schema migration is required.

Compatibility:

- Additive only. `active` is a new required field on a response object, so generated clients are regenerated; the stored `credential.active` column already exists in every database and no data migration runs. Existing single-credential users see no change in behaviour; a provider that stored several credentials previously kept only one row, so no existing data can contradict the new rule.

## 2026-10-16: Sleep Review Box And Guardrail Source Links

- Add the `SessionReview` contract: `ID` (`rvw_` ascending), `Kind` (`question`, `subagent_question`, `guardrail`, `permission`), `Reason`, `Origin`, kind-tagged `Payload` and `Decision`, and the family `Item` read model.
- Add durable Session events `session.review.deferred.1`, `session.review.decided.1`, `session.review.withdrawn.1`, and `session.review.consumed.1`; ephemeral `form.deferred`, `question.deferred`, `guardrail.deferred`, and `permission.deferred`; the `deferred` `Form.State` member; and optional `deferred` on `SessionOrchestration.Question`.
- Add the `server.review` Protocol group: `GET /api/session/:sessionID/review` (`session.review.list`) and `POST /api/session/:sessionID/review/:itemID/decide` (`session.review.decide`), with `ReviewItemNotFoundError`.
- Add `Guardrail.Source { messageID, callID }` and an optional `source` on durable `session.guardrail.decided.1`, `session.guardrail.escalated.1`, and `session.guardrail.dismissed.1`, plus on `Guardrail.Status` decision and dismissal entries. The link names only the reviewed tool call; command text and targets are never copied into these events.
- Add `session.review.list` and `session.review.decide` to `Telemetry.Operation`.

Compatibility:

- Additive only. New events and operations do not change existing payloads; `source` is optional so previously stored guardrail provenance events still decode. Generated clients are regenerated. No data migration runs; review state folds from the new durable events.

## 2026-12-21: Skill Source/Scope Metadata And Plugin Tool Catalog

- Move `ConfigurationScope` (`global = 1`, `project = 2`) into `protocol/ycoding/v5/shared.proto` (preserving qualified type `ycoding.v5.ConfigurationScope`) and add shared enums `Skill_Source` (`builtin`, `project`, `global`, `directory`, `url`) and `Plugin_Kind` (`builtin`, `extension`).
- Add optional `source: Skill_Source` to `Skill_Info` (`skill.list`, local-only) and optional `source: Skill_Source`, `scope: ConfigurationScope`, and `autoinvoke: bool` to `Connector_Catalog_skillsItem` (`catalog.get`, path-free). Per-Session skill activation remains on `session.skills`.
- Add optional `kind: Plugin_Kind` and `tools: Plugin_Info_tools` (`repeated LosslessString items`) to `Plugin_Info` (`plugin.list`, local-only) and optional bounded `plugins: Connector_Catalog_plugins` (`items` of `{ id, kind?, tools?: { items } }`) to `Connector_Catalog` (`catalog.get`, omitted on `commandsOnly: true`), emitting sanitized logical names only (`<= 200` plugins, `<= 256` tools per plugin), preserving absent metadata rather than fabricating zero tools, and reflecting live dynamically registered extension tool updates once reported.
- Add optional `source` to `ycoding_schema::skill::Info` and optional `kind` and `tools` to `ycoding_schema::plugin::Info`, omitted in JSON when absent.

Compatibility:

- Additive only. No new RPCs or role widening (`skill.list` and `plugin.list` remain `LOCAL_CLIENT`-only). Legacy `Skill.Info` and `Plugin.Info` JSON payloads round-trip unchanged. Regenerate Rust (`apps/protocol`), TypeScript (`apps/shared/src/protocol/generated/v5` and `apps/shared/src/client/generated/domain.ts`), and handshake testdata during the combined release pass.

## 2026-12-21: Reversible Workspace Removal Subtype On `session.archive`

- Add optional `payload` (field `2`, matching `session.rename` at `protocol/ycoding/v5/session.proto:5534`, no `input` alias) with `optional bool removed = 1` to `session_archive_Request` so `session.archive` can record reversible workspace removal (`{ removed: true }`) distinctly from regular archive. High-level JS `request.input` remains unchanged.
- Add optional `removed: true` to durable `session.archived.2`.
- Project `time_removed: Option<i64>` alongside `time_archived` via the versioned `SessionTable` codec.
- Add optional `double removed = 6` to `Session_Info_time` (`Session.Info.time.removed`).
- `session.unarchive` clears both `time_archived` and `time_removed`; normal `session.archive` leaves `removed` unset/false. Irreversible `session.remove` and its `session-deleted:` tombstone remain separate and always win.

Compatibility:

- Additive only. No new RPCs or authority widening; existing Session scope and auth checks apply. Old peers and records without `removed` treat archive state as a regular archive. Regenerate Rust and TypeScript bindings and handshake testdata during the combined release pass.

## Interaction detail read

- New read `session.interaction.detail` (ID 4134) returns `Interaction.Detail`: optional `generation`, `target` and `revealed`.
- `revealed` is no longer a field of the Interaction status. The status messages keep their 0.4.6 shape, because 0.4.6 Rust clients refuse unknown fields.

Compatibility:

- A 0.4.6 client never calls the new operation. A newer client on an older runtime gets `unknown_operation` and claims no target kind. Regenerate the bindings and handshake testdata during the combined release pass.

## Additions withheld from a 0.4.6 peer

- `model.list` `configured`, the team shell list `running_truncated`, the incident item `retry` and the usage report row `inclusive` are sent on a direct connection only when the peer's Hello carries this contract digest, and through the remote connector only when the request sets `additions`.
- `model.list`, `session.team.shell.list`, `incident.recent`, `usage.report` and `session.usageReport` requests gain an optional `additions` field. A 0.4.6 service ignores it.
