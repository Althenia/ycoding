# Decisions

## Advisory judgments and category authority

### Shared task context

The decision model and every runtime-purpose evaluator use `SessionDecisionContext.read` in addition to their request evidence. The snapshot is bounded to sixteen recent messages, thirty-two tool parts per message, eight targeted input messages plus eight recorded human inputs, eight pending steers plus eight recorded human steers, eight recent durable reviews, sixty-four Session ceiling rules, sixty-four remembered project grants, and two managed-task ancestors. It includes the current goal, retained summary, tool lifecycle and bounded error observations, review identities and available fingerprints, and explicit coverage limitations. Structured summaries retain objective, decisions, requirements, constraints, blockers and bounded progress separately; coverage reports truncation. A pending queue is future work, not current authority. Request-specific policy applicability and action targets remain the caller's responsibility; the context reader performs no authorization.

Recorded input origin distinguishes human, delegated-task, plugin, review-decision, and unreported-input context. Assistant text, tool results, summaries, delegated claims, and automatic decisions do not establish human approval. Unknown provenance stays unknown. Newer applicable human corrections supersede older intent; an ordinary reversible default is not an invented factual value or a grant of consequential authority.

The snapshot participates in the helper's cache key and is read again before a result settles. `SessionDecisionContext.authorityDigest` fences goals, authority-bearing inputs, summary and grants without treating unrelated sibling-tool progress, unrelated review deferrals, or review-delivery receipts as revocation. Each gate separately fences matching review history through its request applicability. Caller permission, ceiling, and guardrail checks still apply. Explicit `decision` requests receive the same context but remain advisory judgments with no approval authority.

Advisory evidence supplies matching rule origins and request fingerprints without becoming authority. Manual and Auto retain native deny, ceiling, coordinator deny, native spending, and guardrail `deny` rules. Automatic durable provenance stays recorded for audit; historical helper evidence (`yolo`, `baseline`), bounded reply holds, and durable review outcomes retain their existing decoding and audit boundaries.

Each category is independent: `manual` waits for a typed decision without a helper call; `approve_for_me` invokes the hidden `decision` helper model with `SessionDecisionContext` and approves or answers once only when confident (`>= 0.6`), escalating fail-closed to the user on risk, uncertainty, refusal, timeout, unavailable helper, or error (never auto-denying); `auto` applies category-specific automatic rules; Answers Auto uses a model for eligible questions without a valid default or unique recommendation. Permissions Auto settles every `ask` permission request once (`via: auto-permission`, `reply: once`), including explicit-decision requests and prior rejections, while Project coordinator denies, configured denies, permission ceilings, and native spending remain enforced in every mode. Guardrails Auto approves every guardrail `ask` review deterministically regardless of defer, while `deny` rules always block. Answers Auto first uses a valid explicit default or unique `(Recommended)` option. Otherwise, ordinary choice and free-text Questions, Forms without external fields, and managed child questions use the hidden tool-less `auto` agent and typed decision engine with bounded transcript and task context. The helper uses the Session’s selected model, profile and variant unless `agents.auto.model` overrides them. An unavailable route, refusal or uncertain answer leaves the request unanswered for live handling or Defer; no alternative model or profile is substituted. Settlement validates the answer and rechecks the same request and inherited authority. Native spending, external actions, recovery and approvals retain their own gates. An Auto, Approve for me, or Goal answer uses the same model-visible format as a typed answer, and clients render settled questions without provenance lines. Manual requests wait for a typed decision or, while defer is active, move to the review box. Goals add no permission or guardrail authority. Changing an effective category to Auto or Approve for me reconciles its pending requests once across affected family and managed-task descendants under that mode's rules without replaying actions.

Manual does not invoke a runtime evaluator at ask time. An active goal may use the Goal agent for pending routine questions but changes no category authority. Advisory `decision` remains independent of these runtime modes.

Explicit advisory assessments may allow, deny, escalate or refuse within their typed contract; they authorize nothing. Answers Auto uses a valid explicit default or unique Recommended option first. Otherwise its typed route uses the Session model, profile and variant unless `agents.auto.model` overrides them, and must return a valid answer or leave the request unanswered.

Historical guardrail helper assessments decode strict `allow`, `deny` or `escalate` outcomes with bounded reasons and evidence, including earlier `approve_all`, `approve` and `reject` choices. Their grades, confidence thresholds, refusal and failure reasons remain audit data; they do not authorize a new action. Manual retains typed native review; unresolved Manual reviews enter the review box when Defer is on. Advisory judgments remain estimates and never settle a permission, guardrail or review item.

Historical guardrail outcomes retain selected choice, confidence and bounded grades exactly as recorded. Stored legacy `sleep` presence markers normalize to `defer: {}` on read; subsequent writes contain only `defer`. Historical immutable review events with reason `sleep_entry` remain decodable; new events use `defer_entry`. Stored obsolete review fields are ignored. Malformed autonomy state reads as Manual categories.

The root-family `defer: {}` marker persists through inputs and archive changes until explicitly disabled. A legacy `sleep` object maps to Defer only when the new field is absent, and marker contents restore no category setting.

Each helper evaluation appends one durable `session.decision.audited` event with `purpose` (`permission`, `guardrail`, `answer`, or `advisory`), optional `authority` (`yolo` or `baseline` only on stored earlier outcomes; answer assessments record `purpose: answer` without it), `agent`, optional `model`, `outcome` (`succeeded`, `failed`, or `cancelled`), optional failure `reason`, `fingerprint`, optional `invocationKey`, `attempts`, and at most 32 bounded `answers` entries (`name`, `type`, `confidence`, and the typed `answer`, `choice`, `score`, or text `length`). Text answers record only their length; prompts, evidence, and answer text are not stored. Each permission-ask assessment appends `session.permission.assessed` with `requestID`, `outcome` (`allow`, `deny`, or `escalate`), `via` (`auto-permission`, `coordination`, or `yolo` and `baseline` on stored earlier outcomes), optional `reply`, the escalation fields, and optional tool-call `source`. Guardrail decided and escalated events, Status decisions, and replies carry optional `authority` (`yolo` or `baseline` only on stored earlier outcomes); an absent value marks a human, automatic, or fixed-rule outcome and is never inferred. Canonical escalation text prefixes the recorded authority.

The implemented generative adapter admits native `openai-responses`, `openai-responses-websocket`, `openai-chat`, `anthropic-messages`, and ChatGPT Codex HTTP `openai-codex-responses`. Codex WebSocket and unverified compatibility/AI SDK bridge routes fail closed with `unsupported-output` before dispatch. Typed decision semantics do not require JSON generation in principle; this runtime installs no native-classification, logprob-readout, or parsed-answer adapter. Provider protocol support is not evidence of endpoint/model acceptance, calibrated probability, or authorization.

## Scope and defaults

Audit answer names, string choices, and invocation keys use `sha256:` followed by the first 16 hexadecimal digest characters. Boolean choices retain their typed value. Audit records contain no raw caller-controlled identifiers.

Match-verification evidence separates the classifier's executable segment and resolved targets from the original resource text. Its instructions exclude comments, embedded statements, quoted/printed text, and names as grounds for dismissal. Unit tests verify this framing and evidence shape; they do not prove model resistance to adversarial instructions.

Historical guardrail verification and dismissal records remain replayable; Manual and Auto make no runtime helper call. Historical dismissal events retain their rule ID, confidence and source link without command/resource evidence. The strict helper's choice validation remains testable at its advisory/decoder boundary and grants no new runtime authority.

The Location-scoped decision service evaluates advisory agent calls through the configured helper authentication route. Manual, Permissions Auto and Guardrails Auto remain model-free at ask time, and the active goal loop retains its ordinary-question synthesis path.

The helper returns typed judgments and self-reported, uncalibrated confidence, not calibrated probabilities. A judgment is never permission, approval, the user's answer, completion evidence, or authority to change the objective or explicit owner choices. Configuration and authentication follow [Decisions](../docs/configuration.md#decisions). The top-level `decisions` key is unsupported and produces a removed-key diagnostic; decision helper model settings remain supported.

## Decision-agent inputs

Choice enums declare the original JSON types, including both types for mixed boolean and string options. The typed reviewer MUST grade every available option. A graded permission or guardrail approval and a model-selected single-choice answer require at least 0.6 confidence and a margin of at least 0.1 over the nearest competing grade. Multi-choice answers must pass selection and Form validation. Invalid grades or selections, refusal, timeout, and unresolved ambiguity MUST NOT be presented as an answer. Manual is model-free at ask time. Answers Auto bypasses inference for valid explicit defaults and unique recommendations. A Form containing an external acknowledgment field MUST wait for an explicit reply rather than accepting a default or a synthesized acknowledgment.

`Form.Assessment` contains `mode` (`manual`, `auto`, plus historical `yolo`), `sourceSessionID`, and `fields`. Each field contains `key`, `status` (`pending`, `assessed`, `unavailable`, `not_assessed`), nonblank `reason` of at most 500 characters, and optional `grades`, `recommendation`, and `confidence`. Each grade contains the actual `choice`, finite `confidence` in [0,1], and nonblank `evidence` of at most 500 characters. `Form.Info.assessment`, `Question.Request.assessment`, and settled question-tool output reuse this shape. The ephemeral `form.assessed` event carries `{ id, sessionID, assessment }`; reconnect reads it from pending Form snapshots. Assessment updates MUST NOT select controls, authorize actions, overwrite human answers, or revive settled requests. Clients MUST NOT render provenance lines on settled questions.

Native Project coordination reconsideration MUST publish and cache a returned assessment only after its current fingerprint, pending-state, delegation, and autonomy checks. An inconclusive regrade MUST remain pending with its revised evidence. A settled question-tool output MAY carry the existing `Form.ReplySource` as `source`; consumers MUST identify native coordinator authorship and distinguish `via: coordination` from evaluator-selected or deterministic answers without attributing them to the user.

Runtime single-choice and graded-choice helpers MUST redact known credentials from choice values before dispatch, validate responses against those redacted choices, and map validated results back to their original local values. A redaction collision MUST settle as an invalid request without a helper call. Automatic Question, Form, and managed-child answers MUST fence the asking Session's autonomy revision and the ordered managed-ancestor revision chain before settlement. Any change on that chain, including revocation followed by restoration, MUST invalidate the result; unrelated sibling changes MUST NOT invalidate it.

The tool accepts `{ "provider": "agent", "request": { "state": ..., "questions": [...] } }`. State is JSON. Questions are ordered, uniquely named, and bounded to 1–32 per call. Every question has a nonempty `name` of at most 64 characters and nonempty `instructions` of at most 8,192 characters:

- `predicate` asks for a Boolean;
- `choice` supplies 1–255 unique string or Boolean `value` options with optional nonempty descriptions and optional Boolean `grade` (default false);
- `score` supplies 2–10 levels with nonempty labels and optional nonempty descriptions; results use zero-based integer indexes;
- `text` asks for bounded free text with optional `maxLength`, an integer from 1 to 8,192 (default 8,192). This addition changes no existing question or answer field.

String and Boolean choices retain distinct types. Inputs select neither credentials nor the helper model. Send self-contained authorized evidence and observable criteria. Use neutral wording, distinct options including a keep-current/other alternative, and distinguish adjacent score levels. Batch independent questions; separate dependent judgments. Use tests, grep, typechecks, and inventory for facts those checks can settle. Skip trivial choices, routine per-step classification, and repeated unchanged judgments.

```json
{
  "provider": "agent",
  "request": {
    "state": { "alternatives": "Two approaches have comparable cost; requirements are incomplete" },
    "questions": [
      {
        "type": "choice",
        "name": "route",
        "instructions": "Choose the better-supported approach",
        "choices": [
          { "value": "keep-current", "description": "Retain the current approach" },
          { "value": "change", "description": "Use the alternative" }
        ]
      },
      { "type": "predicate", "name": "ready", "instructions": "Does the evidence support starting now?" }
    ]
  }
}
```

The hidden primary `decision` agent has every workspace write and execution tool denied and runs with JSON-only judgment prompts. In `approve_for_me` reviews it can call bounded read-only workspace inspection tools (`inspect_read`, `inspect_list`, `inspect_search`). Its reserved ID (and historical hidden evaluator IDs) cannot be selected for fresh foreground Session creation, explicit switching, or commands. Session creation and switching reject it with HTTP 400 `InvalidRequestError` on `agent`; command rejection precedes template evaluation. Existing-ID adoption preserves the original Session.

Model resolution prefers `agents.decision.model`, then `efficiency.helper_models.decision`, then the owner Session/default. Exact duplicate references are removed without merging profiles or variants. Unavailable explicit profiles are not substituted. The chain enumerates no other accounts or catalog models and does not consume Session-Step `model_fallbacks`. Explicit helper pins remain stable across main-model switches. Supported subscription routes use the selected model’s normal credentials. `auto` permissions, guardrails, and answers make no evaluator call.

Each generative request carries `responseFormat: { type: "json", schema }`, no execution tools, and an initial output limit of 4,096 tokens. Provider lowering uses strict `text.format`, strict `response_format`, or Anthropic `output_config.format`, preserving other protocol options. The local validator remains authoritative for bounds and cross-answer semantics not enforced by a provider's schema subset. A schema-shaped result proves neither factual correctness nor permission.

## Results and abstention

For `grade: true`, a choice answer is `{ name, type: "choice", answer: null, choice: null, score: null, confidence: 0, grades: [{ choice, confidence, evidence }] }`. Grade every listed typed choice exactly once with finite confidence in `[0,1]` and non-whitespace evidence of at most 500 characters. Missing, duplicate, extra, or out-of-range grades, a single pick, and nonzero answer-level confidence are invalid. Graded mode makes no single pick. Single-pick mode omits `grades`; supplying them is invalid. Refusals keep the uniform refusal shape without `grades`.

The helper returns exactly one JSON document with root `decisions`, version `1`, and one answer for each requested name. Every answer contains `name`, `type`, `answer`, `choice`, `score`, and `confidence`; a `text` answer additionally carries its bounded `text` string (at most the question's `maxLength`), and every existing field keeps its meaning. Validated answers retain request order. Only the matching answer field is populated; other fields are `null`. Confidence is finite in `[0, 1]`. Choices must match supplied values with their original type; scores must index supplied levels. Unknown fields, duplicate/missing names, wrong types, out-of-range scores, prose, fenced output, and non-JSON output fail validation. No fabricated default answer exists.

Every question type can abstain with the same existing refusal representation: `type: refusal`, `answer: null`, `choice: null`, `score: null`, and `confidence: 0`. The prompt explicitly requires abstention for insufficient evidence and forbids forcing a value or substituting a low-confidence pick. Refusal is distinct from any real option, including keep-current. Calling agents treat it as uncertainty and gather missing evidence, decide from evidence, or ask the user.

```json
{
  "decisions": {
    "version": 1,
    "answers": [
      { "name": "route", "type": "refusal", "answer": null, "choice": null, "score": null, "confidence": 0 },
      { "name": "ready", "type": "refusal", "answer": null, "choice": null, "score": null, "confidence": 0 }
    ]
  }
}
```

The tool returns the complete `{ provider, response }` envelope as TOON. Structured responses include the selected model reference, `semantics: "model-estimate"`, version, ordered answers, and canonical token usage when reported. For refusal results, a separate model-visible text part states that refusal is uncertainty and directs the caller to missing evidence or the user; it does not alter the structured result. For example, an abstaining choice appears in the envelope as:

```json
{
  "provider": "agent",
  "response": {
    "model": { "providerID": "fixture", "id": "judge" },
    "semantics": "model-estimate",
    "version": 1,
    "answers": [{ "name": "route", "type": "refusal", "answer": null, "choice": null, "score": null, "confidence": 0 }]
  }
}
```

The helper weighs plausible alternatives and estimates how well evidence supports its answer. Self-reporting supplies no calibration guarantee. Set the action threshold by the cost of being wrong. Refusal, errors, low or close confidence, and disagreement with evidence mean uncertainty. Reuse settled judgments until evidence changes; preserve owner choices and guardrails.

## Corrective errors

Invalid calls produce model-visible tool errors with JSON field paths, expected shapes or allowed values, and a minimal valid request. Values and unrecognized key names are redacted, never echoed as evidence. Empty `questions` reports: `questions: expected at least one question; received []. Add one bounded question, or skip the decision tool if no judgment is needed.` An invalid question type identifies `questions[0].type` and the allowed `predicate`, `choice`, `score`, and `text` types.

Failure reasons are `unavailable`, `invalid-request`, `provider-failed`, `timeout`, `input-too-large`, `invalid-output`, `refused`, `truncated-output`, and `unsupported-output`. They identify the failed boundary without credentials, raw helper output, or provider payloads. Refusal can also be a valid answer in a completed document. Guardrail handoff reasons additionally distinguish `escalated`, `conflicting_grades`, and `low_confidence`; choice, confidence, and grades appear only when the helper supplied validated values. Durable events, pending requests, deferred review items, TUI, and web preserve these distinctions.

## Safety, transport, and usage

Permission action `decision` uses resource `agent`. Explicit denials block the call and inherited ceilings also remove it from model-visible tools. Judgment evidence must be authorized for the selected helper model's authentication, privacy, quota, and billing route. Credentials stay outside tool arguments and results.

Deduplication identity includes configured references, exact variants and profiles, actual routes, and account digests. Computing or rechecking that identity MUST NOT refresh credentials. Cache a success only if its identity remains unchanged. One evaluation deadline covers key preflight, model resolution, attempts, joined waits, and the identity recheck.

Serialized input and collected UTF-8 output are each bounded to 1 MiB. Advisory evaluations permit at most two provider attempts on one selected route; `approve_for_me` evaluations permit at most three provider attempts across their configured chain, at most two per candidate. Both share a 60-second total deadline and a 25-second per-attempt limit; standard-match verification retains its 15-second outer deadline. Unavailable and unsupported candidates are skipped without provider dispatch. Invalid or truncated output, timeouts, and retryable transient failures permit bounded recovery; an invalid-output retry adds a fixed schema reminder without echoing the earlier output. Truncation raises the output limit to at most 8,192 tokens within the model's declared output cap. Refusal, authentication failure, invalid input, non-retryable provider failure, and interruption do not trigger route hopping. Exhaustion returns a typed failure; no fabricated structured success or free-text fallback exists. Interruption does not establish upstream cancellation or billing cancellation.

Automatic answer settlement MUST match the captured inherited autonomy revision and digest. Revocation followed by restoration MUST invalidate the result; sibling changes MUST NOT. Pending reconciliation MUST preserve Session ownership, fingerprints and once-only settlement. Permissions and guardrails newly set to `auto` MUST withdraw superseded durable review items with reason `autonomy` without replaying an action or creating a grant. Answers `auto` MUST NOT evaluate or answer a deferred item, withdraw it or synthesize a steer. A new Form under assessment MUST stay out of live reads and notifications. A valid automatic reply publishes `form.replied` without `form.created`. If assessment or reply publication fails, the original fields MUST remain available for live input or durable Review under Defer. Deferred child questions and recovery items MUST retain their independent typed paths. Technical recovery changes no category. Historical handoffs identify model escalation only for a recorded `escalate` choice; absent verdicts never acquire an invented choice.

Provider-request ledger source is `decision`, separate from normal model Steps. Every dispatched attempt settles its own record, including timeout and interruption. Records keep the selected hidden agent and the caller's input ID when supplied. Results aggregate reported token, reasoning, and cache usage across attempts; missing cache reporting remains unknown. Known normal-model catalog prices can price requests; unpriced usage has no priced ledger amount. Cached tokens or zero aggregates do not establish free billing, and subscription catalog costs are estimates, not invoices. Local history and tool results remain durable; no zero-retention guarantee applies. Historical synthetic judgments and optional guardrail risk fields remain replayable; TUI transcript rows keep historical advisory messages hidden by their `decisionInputID` metadata.

## Goal decision loop

While a Session's goal is `active`, Core MUST run one process-local loop that inspects the pending permission asks, guardrail review requests, Forms (question-tool questions are Forms), Question-service requests, and child-task questions in that Session's subtree. A request MUST belong only to its nearest non-archived ancestor-or-self Session with an active goal. The loop MUST react only to events (asks, reviews, Forms, questions, review deferrals, settlements, and committed autonomy writes), MUST serialize work per owner with at most one inspection pass running and one queued, and MUST NOT run a startup pass, timer, or poll. This behavior is active-goal behavior the goal itself does not authorize: it re-applies existing native authority only.

A goal grants answer authority only for ordinary questions outside `auto` answers. The loop MUST reapply current native category authority through `reconsider` with actor `coordinator`, the owner as `coordinatorSessionID` and no `groupID`. It MUST NOT supply permission/guardrail verdicts or call reply, delegated-reply, cancel, Dots or native escalate paths. Its candidates MUST retain manual and human-only reviews, explicit-decision requests, non-routine actions, disabled/expired/out-of-scope delegation and review-box items for typed settlement. This goal-loop filter MUST NOT be treated as revoking direct `auto` or `approve_for_me` category authority applied by admission or separate autonomy reconciliation.

For pending ordinary Forms, Questions and child questions, the loop MUST use valid defaults or a unique recommendation first, then `SessionGoal.synthesize` with `PROMPT_GOAL`, no tools and bounded goal/human-input/summary/review context. Answers Manual MUST NOT block this ordinary-question goal path under a goal the user set; under a goal the Session set, every Manual category MUST wait for the user. Human-only classification MUST read titles, text, descriptions and labels; the Goal agent MUST NOT settle explicit-decision or review-box questions, reject or cancel questions, or claim a human reply. Core validates schema and length, not factual support; refusal, empty/unmatched synthesis or failure MUST preserve the waiting question and reason. Automatic replies MUST carry coordinator `via: goal` provenance and audited helper usage. Questions use `Question.reconsider`; child questions use `SessionOrchestration.reconsiderQuestion` and MUST commit one answer input and one `question_answered` under the child lock with task revision, fingerprint, autonomy and delegation rechecked. A child question has no ask-time assessment marker: the same key can hit the process-local cache, a durable receipt prevents a fresh restart sample, and a model/agent change can produce a fresh sample without changing the key.

Native settlement MUST revalidate under its own lock that the owner's goal is still active at the captured autonomy revision, the request is still in the owner's subtree and not archived, the requesting Session's inherited autonomy is unchanged (and, for guardrails, the family is awake), the delegation policy still permits, and the request is still routine. The loop MUST call `reconsider` at most once per attempt key (request, fingerprint, requesting Session's inherited autonomy revision, authority digest), MUST record a waiting receipt with reason `reconsider-failed` for a failed or defected call and MUST NOT retry it under the same key, including after a goal stop and resume or a pass that lacks the candidate, and MUST NOT assess a candidate that already carries an `approve_for_me` or historical assessment under its current mode again until the key changes. The loop is interrupted only at shutdown, when the in-process pending request also ends, so no retry is possible.

Every waiting, settled, and resumed outcome MUST be one durable synthetic `steer` input in the owner with a deterministic ID (`msg_goaldec_` prefix) and `goalDecision` metadata: outcome, via or reason, rationale, requirement (goal digest, iteration, autonomy revision), candidate (kind, Session, request ID, fingerprint), and source when present. The text MUST be factual, redacted, at most 1000 characters, and MUST NOT read as authorization. Receipts MUST NOT set `inputOrigin` and MUST NOT change the authority digest. Admission MUST NOT wake the owner.

### Goal owner resume

Starting, running, supervising and cancelling children block owner continuation. A waiting child blocks it unless Defer is on and an open child-question review owns the exact waiting question. Only the parent may continue independently; the child remains waiting. Open recovery items always block. Other open family reviews block continuation with Defer off, but never authorize work when Defer is on. A supervisor `wait` must not become a restart directive.

After a native settlement or answer resolves a request with a waiting receipt (a live permission or guardrail approval, a Form or Question reply, a decided review item including a typed rejection but not a dismissal or recovery `stop`, or a child-task question's answer), the loop MUST admit one `resumed` receipt and MUST wake only the goal owner, once, and only when its goal is active, it is not running, it has no blocking child task or family review, no active shell, and no revert in progress, and it is a root Session or its own task is running. Cancellation, interrupt, withdrawal, loss, dismissal, recovery `stop`, a Question rejection, a live Permission or Guardrail rejection (including an agent-switch cancellation), or a task merely leaving `waiting` MUST NOT resume. The loop MUST read only the live reply events: a live Permission or Guardrail rejection (a local reply, an agent-switch cancellation, or a native Dots rejection of a live request) MUST NOT resume the owner, because a native Dots live reply durably records `SessionEvent.DotsDecisionSettled` before the live `Replied` while a local reply and an agent switch emit only the live `Replied`, and `DotsDecisionSettled` MUST NOT be a resume trigger. Only a review-box typed rejection (`session.review.decided`) may resume under the gates, and a live requester continues on its own after any rejection. The loop MUST NOT interrupt, restart, or replay work, disable defer, consume or create a grant, or change autonomy. Resume correlation MUST read only the owner's retained `msg_goaldec_` admission facts matching the settled request's kind, Session, and request ID, MUST apply the pending-history revert fence, and MUST NOT depend on receipt message rows that history pruning can remove.
