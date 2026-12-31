import { enumLabels } from "../client/generated/domain"
import type { RemoteFeatureReport } from "./usage-features"
import { Telemetry_RequestSample_operationSchema } from "../protocol/generated/v5/ycoding/v5/platform_pb"
import { parseProviderAuthInput, providerAuthOperations } from "./provider-auth.ts"
import { isSessionDirectoryPath } from "./session-directory.ts"
import { validSessionForkMessageID, validSessionRelocateWorkspaceID, validSessionRenameTitle } from "./session-actions.ts"
export { customEndpointChoice, isBuiltInProvider, providerChoices } from "../protocol/provider-choices"
export { parseProviderAuthInput, providerAuthOperations, isProviderAuthorizationURL, type ProviderAuthOperation, type ProviderAuthInput, type ProviderAuthTarget, type ProviderAuthInfo, type ProviderAuthAttempt, type ProviderAuthStatus, type ProviderAuthRefresh, type ProviderAuthPrompt } from "./provider-auth.ts"
export { RemoteProtocolVersion, RemoteWebSocketPath, RelayLimits, remoteDescriptors, relayDescriptors, remoteEventTypes, createRelayConnection, receiveBinary, frameReservation, handoffBinary, Connection, ReservationBudget, FailureCategory, PeerRole, WireLimit } from "./binary"
export { takeAsset } from "./asset"
export { startVoice, VoiceStartError, voiceCatalog, voiceSelectionValid, type VoicePersona, type VoiceRoute, type VoiceChoice, type VoiceOptions, type VoiceStream, type VoiceEvent, type VoiceProvider, type VoiceStatus, type VoiceError } from "./voice"
export { httpBulkQuery, readHttpBulk, readMoqBulk } from "./http"
export { quotaFromWire, quotaToWire } from "./quota"
export { readFeatureReport, type RemoteFeatureReport, type RemoteFeatureRow, type RemoteFeatureArm, type RemoteFeaturePoint } from "./usage-features"
export { createRemoteConnection, remotePayloadCodecs, encodeRemoteRequest, decodeRemoteResult, decodeRemoteEvent, encodeRemoteScope, decodeRemoteScope } from "./client"
export type { RemoteConnectionOptions, RemotePayload } from "./client"
export * from "./payloads"
export type { Decision, Options, EventMetadata, Prepared, Incoming } from "../protocol/v5/connection/index"
export { MOQ_SUBPROTOCOL, MoqCarrier, type MoqClose } from "../protocol/v5/moq"
export { create, encodeStrict, decodeStrict, encodeLossless, decodeLossless, FrameSchema, ScopeSchema, LosslessStringSchema, ControlSchema, TypedPayloadSchema, ResultSchema, PublicEventSchema, SessionLogItemSchema, EventRecordSchema, EventBatchSchema, StreamEndSchema, BulkStartSchema, BulkPieceSchema, BulkEndSchema, LedgerClass, ContentKind, Streaming, MutationClass, Settlement, ScopeKind, PriorityMode, AttentionNeed, NoticeCategory } from "../protocol/v5/index"
export type { Frame, Scope, LosslessString, Control, TypedPayload, PublicEvent, SessionLogItem, EventRecord, EventBatch, BulkStart, BulkPiece, BulkEnd, AssetMetadataResult, OperationDescriptor, Notice, Presentation, Status, Completion } from "../protocol/v5/index"
export { isSessionDirectoryPath } from "./session-directory.ts"
export {
  REMOTE_SESSION_ACTIONS,
  isRemoteSessionActionAuthorized,
  remoteSessionActionAvailability,
  remoteSessionActionEligibilityReason,
  remoteSessionActionOperation,
  remoteSessionActionUnavailableReason,
  validSessionForkMessageID,
  validSessionRelocateWorkspaceID,
  validSessionRenameTitle,
  type RemoteSessionAction,
  type RemoteSessionActionAvailability,
  type RemoteSessionEligibilityTarget,
} from "./session-actions.ts"

/** Operations the relay proxies. Every other operation is rejected. */
export const remoteOperations = [
  ...providerAuthOperations,
  "integration.switches.get",
  "integration.switches.set",
  "agent.settings.get",
  "agent.settings.set",
  "workspace.list",
  "fs.browse",
  "workspace.open",
  "session.list",
  "session.active",
  "session.get",
  "session.fork",
  "session.rename",
  "session.relocate",
  "session.remove",
  "session.messages",
  "session.capturedChanges.list",
  "session.compaction.list",
  "session.compact",
  "session.snapshot",
  "session.pending.list",
  "session.pending.remove",
  "session.pending.steer",
  "session.pending.edit",
  "session.message.delete",
  "session.message.rate",
  "session.regenerate",
  "session.revert.stage",
  "session.revert.clear",
  "vcs.branch",
  "vcs.diff",
  "session.scenario.save",
  "session.scenario.list",
  "session.attachment.read",
  "session.artifact.read",
  "session.artifact.resolve",
  "session.artifact.list",
  "session.file.read",
  "session.file.open",
  "session.interaction.status",
  "session.interaction.detail",
  "session.interaction.preview",
  "session.interaction.stop",
  "session.interaction.resume",
  "session.interaction.control",
  "session.interaction.capabilities",
  "mcp.list",
  "mcp.add",
  "mcp.connect",
  "mcp.disconnect",
  "mcp.resource.catalog",
  "mcp.app.view",
  "mcp.app.call",
  "mcp.app.resource",
  "session.message.stream",
  "session.todo.list",
  "session.subagent.list",
  "session.pin",
  "session.archive",
  "session.unarchive",
  "session.unpin",
  "session.subagent.cancel",
  "session.subagent.message",
  "session.subagent.resume",
  "session.subagent.answer",
  "session.team.economics",
  "session.team.shell.list",
  "session.team.shell.kill",
  "session.team.shell.control",
  "session.side-chat.list",
  "session.side-chat.create",
  "session.family.activity",
  "session.log",
  "session.log.read",
  "session.subscribe",
  "session.unsubscribe",
  "session.prompt",
  "session.attachment.upload",
  "session.interrupt",
  "session.prediction",
  "session.promptGenerate",
  "session.permission.list",
  "session.permission.reply",
  "session.guardrail.status",
  "session.guardrail.request.list",
  "session.guardrail.reply",
  "session.guardrail.cancel",
  "session.guardrail.retry",
  "session.review.list",
  "session.review.decide",
  "session.form.list",
  "session.form.reply",
  "session.form.cancel",
  "session.shell.output",
  "session.autonomy.get",
  "session.autonomy.set",
  "session.create",
  "session.status",
  "session.catalog",
  "workspace.catalog",
  "session.file.find",
  "workspace.file.find",
  "session.switchModel",
  "session.switchAgent",
  "session.command",
  "dots.get",
  "dots.set",
  "dots.attach",
  "dots.detach",
  "dots.remove",
  "session.skill",
  "session.skills",
  "session.resolveSkillConflict",
  "usage.providers",
  "usage.summary",
  "usage.report",
  "session.usageReport",
  "session.promptCosts",
  "session.taskCosts",
  "usage.forecast",
  "usage.dashboard",
  "incident.report",
  "incident.recent",
  "incident.guidance",
  "incident.guidance.clear",
  "coordination.settings",
  "coordination.list",
  "coordination.create",
  "coordination.get",
  "coordination.update",
  "coordination.delete",
  "coordination.recipients.get",
  "coordination.recipients.set",
  "coordination.attach",
  "coordination.detach",
  "coordination.board",
  "coordination.continuity",
  "machine.update.get",
  "machine.keepAwake.get",
  "machine.keepAwake.set",
  "machine.autonomyDefaults.get",
  "machine.autonomyDefaults.set",
  "machine.telemetry.consent.get",
  "machine.telemetry.consent.set",
  "machine.latency.append",
  "machine.latency.list",
] as const

/** Operations that address one session and therefore require `sessionID`. */
export const remoteSessionOperations = [
  "session.get",
  "session.fork",
  "session.rename",
  "session.relocate",
  "session.remove",
  "session.messages",
  "session.capturedChanges.list",
  "session.compaction.list",
  "session.compact",
  "session.snapshot",
  "session.pending.list",
  "session.pending.remove",
  "session.pending.steer",
  "session.pending.edit",
  "session.message.delete",
  "session.message.rate",
  "session.regenerate",
  "session.revert.stage",
  "session.revert.clear",
  "vcs.branch",
  "vcs.diff",
  "session.scenario.save",
  "session.scenario.list",
  "session.attachment.read",
  "session.artifact.read",
  "session.artifact.resolve",
  "session.artifact.list",
  "session.file.read",
  "session.file.open",
  "session.interaction.status",
  "session.interaction.detail",
  "session.interaction.preview",
  "session.interaction.stop",
  "session.interaction.resume",
  "session.interaction.control",
  "session.interaction.capabilities",
  "mcp.list",
  "mcp.add",
  "mcp.connect",
  "mcp.disconnect",
  "mcp.resource.catalog",
  "mcp.app.view",
  "mcp.app.call",
  "mcp.app.resource",
  "session.message.stream",
  "session.todo.list",
  "session.subagent.list",
  "session.pin",
  "session.archive",
  "session.unarchive",
  "session.unpin",
  "session.subagent.cancel",
  "session.subagent.message",
  "session.subagent.resume",
  "session.subagent.answer",
  "session.team.economics",
  "session.team.shell.list",
  "session.team.shell.kill",
  "session.team.shell.control",
  "session.side-chat.list",
  "session.side-chat.create",
  "session.family.activity",
  "session.log",
  "session.log.read",
  "session.subscribe",
  "session.unsubscribe",
  "session.prompt",
  "session.attachment.upload",
  "session.interrupt",
  "session.prediction",
  "session.promptGenerate",
  "session.permission.list",
  "session.permission.reply",
  "session.guardrail.status",
  "session.guardrail.request.list",
  "session.guardrail.reply",
  "session.guardrail.cancel",
  "session.guardrail.retry",
  "session.review.list",
  "session.review.decide",
  "session.form.list",
  "session.form.reply",
  "session.form.cancel",
  "session.shell.output",
  "session.autonomy.get",
  "session.autonomy.set",
  "session.catalog",
  "session.file.find",
  "session.switchModel",
  "session.switchAgent",
  "session.command",
  "session.skill",
  "session.skills",
  "session.resolveSkillConflict",
  "session.usageReport",
  "session.promptCosts",
  "session.taskCosts",
] as const

export type RemoteOperation = (typeof remoteOperations)[number]

export type RemoteDotsComputerTarget = { readonly dotID: string; readonly threadID: string; readonly environmentID: string; readonly revision: string }

export type RemoteDotsStatus = {
  readonly access: { readonly enabled: boolean; readonly revision: number }
  readonly configuration: { readonly ready: boolean; readonly profile?: string; readonly message?: string }
  readonly connection: { readonly state: "unavailable" | "off" | "connecting" | "connected" | "error"; readonly hostname?: string; readonly name?: string; readonly message?: string }
  readonly computer?: {
    readonly state: "attached" | "detached" | "unavailable" | "removed"
    readonly message?: string
    readonly name?: string
    readonly target?: RemoteDotsComputerTarget
    readonly readiness?: "connected" | "offline" | "unknown"
    readonly usableForTasks?: boolean
    readonly dotEnvironment?: RemoteDotsEnvironment
  }
}

export type RemoteDotsEnvironment = { readonly status: string; readonly capabilities: readonly { readonly type: string; readonly status: string }[] }

export function readDotsStatus(value: unknown): RemoteDotsStatus | undefined {
  if (!isRecord(value) || !isRecord(value.access) || !isRecord(value.configuration) || !isRecord(value.connection)) return undefined
  const access = value.access
  const configuration = value.configuration
  const connection = value.connection
  if (typeof access.enabled !== "boolean" || typeof access.revision !== "number" || !Number.isSafeInteger(access.revision) || access.revision < 0 ||
    typeof configuration.ready !== "boolean" || !dotsDisplayValue(configuration.profile, 256) || !dotsDisplayValue(configuration.message, 500) ||
    !dotsDisplayValue(connection.hostname, 256) || !dotsDisplayValue(connection.name, 256) || !dotsDisplayValue(connection.message, 500)) return undefined
  const state = connection.state
  if (state !== "unavailable" && state !== "off" && state !== "connecting" && state !== "connected" && state !== "error") return undefined
  const computer = readDotsComputer(value.computer)
  if (computer === null) return undefined
  return {
    access: { enabled: access.enabled, revision: access.revision },
    configuration: { ready: configuration.ready, ...(configuration.profile === undefined ? {} : { profile: configuration.profile }), ...(configuration.message === undefined ? {} : { message: configuration.message }) },
    connection: { state, ...(connection.hostname === undefined ? {} : { hostname: connection.hostname }), ...(connection.name === undefined ? {} : { name: connection.name }), ...(connection.message === undefined ? {} : { message: connection.message }) },
    ...(computer === undefined ? {} : { computer }),
  }
}

function readDotsComputer(value: unknown): RemoteDotsStatus["computer"] | null {
  if (value === undefined) return undefined
  if (!isRecord(value) || !dotsDisplayValue(value.message, 500) || !dotsDisplayValue(value.name, 256)) return null
  const target = value.target === undefined ? undefined : readDotsComputerTarget(value.target)
  if (target === null) return null
  const state = value.state
  if (state !== "attached" && state !== "detached" && state !== "unavailable" && state !== "removed") return null
  const readiness = value.readiness
  if (readiness !== undefined && readiness !== "connected" && readiness !== "offline" && readiness !== "unknown") return null
  if (value.usableForTasks !== undefined && typeof value.usableForTasks !== "boolean") return null
  const dotEnvironment = value.dotEnvironment === undefined ? undefined : readDotsEnvironment(value.dotEnvironment)
  if (dotEnvironment === null) return null
  return {
    state,
    ...(value.message === undefined ? {} : { message: value.message }),
    ...(value.name === undefined ? {} : { name: value.name }),
    ...(target === undefined ? {} : { target }),
    ...(readiness === undefined ? {} : { readiness }),
    ...(value.usableForTasks === undefined ? {} : { usableForTasks: value.usableForTasks }),
    ...(dotEnvironment === undefined ? {} : { dotEnvironment }),
  }
}

function readDotsEnvironment(value: unknown): RemoteDotsEnvironment | null {
  if (!isRecord(value) || !dotsStatusIdentifier(value.status) || !Array.isArray(value.capabilities) || value.capabilities.length > 16) return null
  const capabilities: { type: string; status: string }[] = []
  for (const item of value.capabilities) {
    if (!isRecord(item) || !dotsStatusIdentifier(item.type) || !dotsStatusIdentifier(item.status)) return null
    capabilities.push({ type: item.type, status: item.status })
  }
  return { status: value.status, capabilities }
}

function dotsStatusIdentifier(value: unknown): value is string {
  return typeof value === "string" && /^[a-z][a-z0-9_-]{0,63}$/.test(value)
}

export function readDotsComputerTarget(value: unknown): RemoteDotsComputerTarget | null {
  if (!isRecord(value) || Object.keys(value).some((key) => !["dotID", "threadID", "environmentID", "revision"].includes(key)) ||
    !dotsTargetID(value.dotID) || !dotsTargetID(value.threadID) || !dotsTargetID(value.environmentID) ||
    typeof value.revision !== "string" || !/^[a-f0-9]{64}$/.test(value.revision)) return null
  return { dotID: value.dotID, threadID: value.threadID, environmentID: value.environmentID, revision: value.revision }
}

function dotsTargetID(value: unknown): value is string {
  return typeof value === "string" && value.length > 0 && value.length <= 256
}

function dotsDisplayValue(value: unknown, limit: number): value is string | undefined {
  return value === undefined || typeof value === "string" && value.length > 0 && value.length <= limit && !/[\u0000-\u001f\u007f-\u009f]/.test(value)
}

export function remoteDotsPeerLabel(metadata: unknown): string | undefined {
  if (!isRecord(metadata) || !isRecord(metadata.dots)) return
  const peer = metadata.dots
  if (peer.origin !== "dots-peer" || ![peer.profile, peer.dotID, peer.threadID, peer.itemID].every((value) => typeof value === "string" && value.length > 0)) return
  if (peer.turnID !== undefined && (typeof peer.turnID !== "string" || peer.turnID.length === 0)) return
  return `Dot ${peer.dotID} · external peer · ${peer.threadID}`.replace(/[\u0000-\u001f\u007f]/g, "�")
}

/**
 * Ordering class of every relay-proxied operation. Reads never wait for another request's
 * admission. Mutations keep arrival order per Session, or per connection when sessionless.
 * Typed against RemoteOperation so a new operation fails typecheck until it is classified.
 */
export const remoteOperationAccess: Record<RemoteOperation, "read" | "mutation"> = {
  "integration.switches.get": "read",
  "integration.switches.set": "mutation",
  "agent.settings.get": "read",
  "agent.settings.set": "mutation",
  "provider.auth.list": "read",
  "provider.auth.key": "mutation",
  "provider.auth.begin": "mutation",
  "provider.auth.status": "mutation",
  "provider.auth.complete": "mutation",
  "provider.auth.cancel": "mutation",
  "provider.auth.refresh": "mutation",
  "workspace.list": "read",
  "fs.browse": "read",
  "workspace.open": "mutation",
  "session.list": "read",
  "session.active": "read",
  "session.get": "read",
  "session.remove": "mutation",
  "session.fork": "mutation",
  "session.rename": "mutation",
  "session.relocate": "mutation",
  "session.messages": "read",
  "session.capturedChanges.list": "read",
  "session.compaction.list": "read",
  "session.compact": "mutation",
  "session.snapshot": "read",
  "session.pending.list": "read",
  "session.pending.remove": "mutation",
  "session.pending.steer": "mutation",
  "session.pending.edit": "mutation",
  "session.message.delete": "mutation",
  "session.message.rate": "mutation",
  "session.regenerate": "mutation",
  "session.revert.stage": "mutation",
  "session.revert.clear": "mutation",
  "vcs.branch": "read",
  "vcs.diff": "read",
  "session.scenario.save": "mutation",
  "session.scenario.list": "read",
  "session.attachment.read": "read",
  "session.artifact.read": "read",
  "session.artifact.resolve": "read",
  "session.artifact.list": "read",
  "session.file.read": "read",
  "session.file.open": "mutation",
  "session.interaction.status": "read",
  "session.interaction.detail": "read",
  "session.interaction.preview": "read",
  "session.interaction.stop": "mutation",
  "session.interaction.resume": "mutation",
  "session.interaction.control": "mutation",
  "session.interaction.capabilities": "read",
  "mcp.list": "read",
  "mcp.add": "mutation",
  "mcp.connect": "mutation",
  "mcp.disconnect": "mutation",
  "mcp.resource.catalog": "read",
  "mcp.app.view": "read",
  "mcp.app.call": "mutation",
  "mcp.app.resource": "read",
  "session.message.stream": "read",
  "session.todo.list": "read",
  "session.subagent.list": "read",
  "session.pin": "mutation",
  "session.archive": "mutation",
  "session.unarchive": "mutation",
  "session.unpin": "mutation",
  "session.subagent.cancel": "mutation",
  "session.subagent.message": "mutation",
  "session.subagent.resume": "mutation",
  "session.subagent.answer": "mutation",
  "session.team.economics": "read",
  "session.team.shell.list": "read",
  "session.team.shell.kill": "mutation",
  "session.team.shell.control": "mutation",
  "session.side-chat.list": "read",
  "session.side-chat.create": "mutation",
  "session.family.activity": "read",
  "session.log": "read",
  "session.log.read": "read",
  "session.subscribe": "mutation",
  "session.unsubscribe": "mutation",
  "session.prompt": "mutation",
  "session.attachment.upload": "mutation",
  "session.interrupt": "mutation",
  "session.prediction": "mutation",
  "session.promptGenerate": "mutation",
  "session.permission.list": "read",
  "session.permission.reply": "mutation",
  "session.guardrail.status": "read",
  "session.guardrail.request.list": "read",
  "session.guardrail.reply": "mutation",
  "session.guardrail.cancel": "mutation",
  "session.guardrail.retry": "mutation",
  "session.review.list": "read",
  "session.review.decide": "mutation",
  "session.form.list": "read",
  "session.form.reply": "mutation",
  "session.form.cancel": "mutation",
  "session.shell.output": "read",
  "session.autonomy.get": "read",
  "session.autonomy.set": "mutation",
  "session.create": "mutation",
  "session.status": "read",
  "session.catalog": "read",
  "workspace.catalog": "read",
  "session.file.find": "read",
  "workspace.file.find": "read",
  "session.switchModel": "mutation",
  "session.switchAgent": "mutation",
  "session.command": "mutation",
  "dots.get": "read",
  "dots.set": "mutation",
  "dots.attach": "mutation",
  "dots.detach": "mutation",
  "dots.remove": "mutation",
  "session.skill": "mutation",
  "session.skills": "read",
  "session.resolveSkillConflict": "mutation",
  "usage.providers": "read",
  "usage.summary": "read",
  "usage.report": "read",
  "session.usageReport": "read",
  "session.promptCosts": "read",
  "session.taskCosts": "read",
  "usage.forecast": "read",
  "usage.dashboard": "read",
  "incident.report": "read",
  "incident.recent": "read",
  "incident.guidance": "read",
  "incident.guidance.clear": "mutation",
  "coordination.settings": "read",
  "coordination.list": "read",
  "coordination.create": "mutation",
  "coordination.get": "read",
  "coordination.update": "mutation",
  "coordination.delete": "mutation",
  "coordination.recipients.get": "read",
  "coordination.recipients.set": "mutation",
  "coordination.attach": "mutation",
  "coordination.detach": "mutation",
  "coordination.board": "read",
  "coordination.continuity": "read",
  "machine.update.get": "read",
  "machine.keepAwake.get": "read",
  "machine.keepAwake.set": "mutation",
  "machine.autonomyDefaults.get": "read",
  "machine.autonomyDefaults.set": "mutation",
  "machine.telemetry.consent.get": "read",
  "machine.telemetry.consent.set": "mutation",
  "machine.latency.append": "mutation",
  "machine.latency.list": "read",
}

export type RemoteLatencySample =
  | { readonly kind: "request"; readonly at: string; readonly operation: Exclude<RemoteOperation, "machine.latency.append" | "machine.latency.list" | "machine.telemetry.consent.get" | "machine.telemetry.consent.set" | "mcp.app.view" | "mcp.app.call" | "mcp.app.resource">; readonly outcome: "ok" | "failed" | "unknown" | "unavailable";
    readonly reason?: "not-connected" | "in-flight-limit" | "request-limit" | "cancelled"; readonly queueMs: number; readonly settlementMs?: number; readonly totalMs: number }
  | { readonly kind: "long-task"; readonly at: string; readonly durationMs: number }
  | { readonly kind: "client"; readonly at: string; readonly surface: "web"; readonly metric: "prompt.admit" | "stream.delay" | "transcript.load"; readonly durationMs: number }

export type RemoteTelemetryConsent = { readonly enabled: boolean; readonly noticeVersion: 1; readonly decidedAt: number }
export type RemoteTelemetryConsentState = { readonly noticeVersion: 1; readonly consent?: RemoteTelemetryConsent }

export type RemoteCapturedChangesPage = {
  readonly data: readonly {
    readonly placementMessageID: string
    readonly path: string
    readonly additions: number
    readonly deletions: number
    readonly status: "created" | "deleted" | "modified"
    readonly files: readonly { readonly diff: string; readonly path: string; readonly additions: number; readonly deletions: number; readonly status: "created" | "deleted" | "modified"; readonly unavailable?: boolean }[]
  }[]
  readonly cursor?: { readonly next?: string }
}

export type RemoteCompactionHistory = {
  readonly data: readonly {
    readonly jobID: string
    readonly trigger: string
    readonly status: "pending" | "running" | "completed" | "failed"
    readonly metrics?: { readonly excludedMessages: number; readonly excludedParts: number; readonly inputTokens: number; readonly retainedTokens: number }
    readonly created: number
    readonly code?: string
  }[]
  readonly truncated: boolean
  readonly completedBefore: number
  readonly completedCount: number
  readonly totalSavedTokens: number
  /** What the Session's own stored messages amount to, on the newest page only. */
  readonly original?: { readonly messages: number; readonly estimatedTokens: number; readonly earliestMessageID?: string; readonly complete: boolean }
  readonly older?: string
  /** A live entry pushed the oldest one out, so `older` no longer names the place right before this page. */
  readonly moved?: true
}

export type RemoteFamilyActivity = {
  readonly sessionID: string
  readonly executing: boolean
  readonly executionID?: string
  readonly activity?: {
    readonly kind: "tool" | "thinking" | "replying"
    readonly room: "research" | "qa" | "meeting" | "developer" | "hold"
    readonly text: string
  }
}

export type RemoteWorkspaceInfo = {
  readonly id: string
  readonly projectID: string
  readonly directory: string
  readonly workspaceID?: string
  readonly name?: string
  readonly branch?: string
}

/** Shared bounds. Both sides enforce the same numbers so neither can drift. */
export const RemoteLimits = {
  goalSetTimeoutMs: 5 * 60_000,
  compactionTimeoutMs: 5 * 60_000,
  /**
   * Browser outcome budget for one `dots.get` or `dots.set`. The native status read it
   * covers finishes inside `dotsComputerObserveMs`, leaving the remainder of this budget for
   * local configuration, credential and enrollment reads plus relay and serialization time.
   */
  dotsStatusMs: 30_000,
  /** Overall deadline for one native Dot-computer observation, including every upstream request in it. */
  dotsComputerObserveMs: 20_000,
  /** Deadline for one upstream Dot attachment request. */
  dotsConnectMs: 15_000,
  /** Browser outcome budget for `dots.attach`, `dots.detach` and `dots.remove`, which observe, send one request and observe again. */
  dotsAttachMs: 90_000,
  maxClientMessageChars: 32_768,
  maxAttachmentChunkChars: 28_000,
  maxAttachmentChunks: 1_024,
  maxAttachmentBytes: 20 * 1024 * 1024,
  maxConnectionAttachmentBytes: 40 * 1024 * 1024,
  maxAttachmentUploads: 64,
  maxPromptSkills: 200,
  attachmentTtlMs: 10 * 60_000,
  maxAgentMessageChars: 262_144,
  maxPendingRequestsPerClient: 32,
  maxSessionListPage: 200,
  maxCompletionBatch: 200,
  maxStatusSessions: 500,
  maxAlertTitleChars: 120,
  maxSessionTitleChars: 120,
  maxFamilyMembers: 16,
  maxCompactionHistory: 100,
  maxSubscriptionsPerClient: 64,
  maxNoticeBatch: 100,
  noticePageSize: 50,
  maxRequestIDChars: 64,
  maxSessionIDChars: 128,
  maxErrorCodeChars: 64,
  maxErrorMessageChars: 512,
  maxClientRequestsPerWindow: 120,
  maxLatencyBatch: 20,
  maxLatencyDurationMs: 600_000,
  maxLatencyPage: 200,
  clientRateWindowMs: 10_000,
  maxAgentMessagesPerWindow: 500,
  agentRateWindowMs: 10_000,
  /** Bounded chunk count per response; larger values are a policy violation. */
  maxChunksPerResponse: 64,
  /** Events one `events` frame may carry for a session. */
  maxEventBatch: 64,
  /** Consecutive out-of-policy agent frames tolerated before the agent is closed. */
  maxAgentViolations: 8,
  agentHeartbeatIntervalMs: 20_000,
  agentOfflineConfirmMs: 2 * 20_000,
  pushTestIntervalMs: 60_000,
} as const

export function isWellFormedBase64(value: string): boolean {
  if (value.length % 4 !== 0) return false
  const padding = value.endsWith("==") ? 2 : value.endsWith("=") ? 1 : 0
  for (let index = 0; index < value.length - padding; index++) {
    const code = value.charCodeAt(index)
    if (!((code >= 65 && code <= 90) || (code >= 97 && code <= 122) ||
      (code >= 48 && code <= 57) || code === 43 || code === 47)) return false
  }
  return true
}

/** WebSocket close codes the relay uses. */
export const RemoteCloseCode = {
  normal: 1000,
  unsupported: 1003,
  policyViolation: 1008,
  tooLarge: 1009,
  serviceRestart: 1012,
  unauthorized: 4401,
  forbidden: 4403,
  agentConflict: 4409,
} as const

export type RemoteErrorCode =
  | "invalid_message"
  | "message_too_large"
  | "unknown_operation"
  | "session_required"
  | "session_not_allowed"
  | "subagent_read_only"
  | "not_found"
  | "message_read"
  | "message_not_owned"
  | "not_subscribed"
  | "rate_limited"
  | "timeout"
  | "service_unavailable"
  | "disk_full"
  | "agent_unavailable"
  | "outcome_unknown"
  | "forbidden"
  | "telemetry_disabled"
  | "unauthorized"
  | "internal_error"

const remoteErrorCodes: readonly RemoteErrorCode[] = [
  "invalid_message",
  "message_too_large",
  "unknown_operation",
  "session_required",
  "session_not_allowed",
  "subagent_read_only",
  "not_found",
  "message_read",
  "message_not_owned",
  "not_subscribed",
  "rate_limited",
  "timeout",
  "service_unavailable",
  "disk_full",
  "agent_unavailable",
  "outcome_unknown",
  "forbidden",
  "telemetry_disabled",
  "unauthorized",
  "internal_error",
]

export type RemoteError = { readonly code: RemoteErrorCode; readonly message: string }

export type RemoteRequest = {
  readonly type: "request"
  readonly id: string
  readonly operation: RemoteOperation
  readonly sessionID?: string
  readonly input?: Readonly<Record<string, unknown>>
}

/**
 * A response too large for one frame is sent as ordered chunks of the JSON text
 * of its value. `value` is then a string slice; the client concatenates slices in
 * index order and parses once `last` arrives. Nothing is truncated or dropped.
 */
export type RemoteResponseChunk = { readonly index: number; readonly last: boolean }

export type RemoteSucceededResponse = {
  readonly type: "response"
  readonly id: string
  readonly ok: true
  readonly value: unknown
  readonly chunk?: RemoteResponseChunk
}
export type RemoteFailedResponse = { readonly type: "response"; readonly id: string; readonly ok: false; readonly error: RemoteError }
export type RemoteResponse = RemoteSucceededResponse | RemoteFailedResponse

export type RemoteEvent = { readonly type: "event"; readonly sessionID: string; readonly event: unknown }
/**
 * Ordered events for one session coalesced into one frame. The agent batches
 * per session so control frames and other sessions' streams interleave instead
 * of queueing behind a burst; the client applies a batch atomically.
 */
export type RemoteEventBatch = { readonly type: "events"; readonly sessionID: string; readonly events: readonly unknown[] }
/** Delivery preference for this client's event stream; `background` allows longer coalescing. */
export type RemotePriorityMode = "interactive" | "background"
export type RemotePriorityHint = { readonly type: "priority"; readonly mode: RemotePriorityMode }
export type RemotePriority = { readonly type: "priority"; readonly clientID: string; readonly mode: RemotePriorityMode }
/** Bounded invalidation: clients page the authoritative backend list after receipt. */
export type RemoteSessions = { readonly type: "sessions" }
export type RemoteAttentionNeed = "permission" | "question" | "review"
export type RemoteRecoveryChoice = "continue" | "stop"
export const remoteRecoveryChoices: readonly RemoteRecoveryChoice[] = ["continue", "stop"]
export type RemoteStoppedRecovery = { readonly itemID: string }
export function isRemoteReviewItemID(value: unknown): value is string {
  return typeof value === "string" && value.length <= 128 && /^rvw_[A-Za-z0-9_-]+$/.test(value)
}
export type RemoteNoticeAudience = { readonly muted: boolean; readonly excludedSubscriptionIds: readonly string[] }
export type RemoteAttentionDetail = { readonly audience?: RemoteNoticeAudience; readonly sessionID: string; readonly title?: string; readonly need?: RemoteAttentionNeed; readonly coordinatorSessionIDs?: readonly string[] }
export type RemoteStatus = { readonly type: "status"; readonly running: readonly string[]; readonly attention: readonly string[]; readonly outstanding?: readonly string[]; readonly failed?: readonly string[]; readonly lost?: readonly string[];
  readonly details?: readonly RemoteAttentionDetail[] }
export type RemoteWorkCompletion = { readonly audience?: RemoteNoticeAudience; readonly id: string; readonly seq: number; readonly created: number; readonly sessionID: string; readonly title?: string; readonly coordinatorSessionIDs?: readonly string[] }
export type RemoteAlertDetail = { readonly title?: string; readonly need?: RemoteAttentionNeed | "failed" | "blocked" | "lost"; readonly repeat?: true; readonly coordinatorSessionIDs?: readonly string[] }
export type RemoteBlocked = { readonly type: "blocked"; readonly sessionID: string; readonly title?: string; readonly coordinatorSessionIDs?: readonly string[] }
export type RemoteCompletions = { readonly type: "completions"; readonly data: readonly RemoteWorkCompletion[]; readonly more: boolean }
export type RemoteSubscriptions = {
  readonly type: "subscriptions"
  readonly clientID: string
  readonly sessionIDs: readonly string[]
}
export type RemoteHeartbeat = { readonly type: "ping" } | { readonly type: "pong" }
export type RemoteCancel = { readonly type: "cancel"; readonly id: string }

export type RemoteQuota = { readonly providerID: string; readonly windowID: string;
  readonly milestone: "almost-out" | "cutting-it-close" | "will-run-out"; readonly resetAt: number }
export type RemoteQuotaFrame = RemoteQuota & { readonly type: "quota" }
export type RemoteQuotaResult = RemoteQuota & { readonly type: "quota.result"; readonly status: "settled" | "pending" }
export type RemoteQuotaNotice = RemoteQuota & { readonly type: "notice.quota"; readonly at: number }

export function quotaKey(quota: RemoteQuota): string {
  return JSON.stringify([quota.providerID, quota.windowID, quota.milestone, Math.round(quota.resetAt / 60_000)])
}

export const remoteNoticeOperations = ["notice.subscribe", "notice.list", "notice.read", "notice.readAll"] as const
export type RemoteNoticeOperation = (typeof remoteNoticeOperations)[number]
export type RemoteNoticeCategory = "approval-requested" | "agent-completed"
export type RemoteNotice = {
  readonly id: string
  readonly category: RemoteNoticeCategory
  readonly sessionID: string
  readonly createdAt: number
}
export type RemoteNoticeRequest = {
  readonly type: "request"
  readonly id: string
  readonly operation: RemoteNoticeOperation
  readonly input?: { readonly ids: readonly string[] } | { readonly before: string }
}
export type RemoteNoticePage = {
  readonly notices: readonly RemoteNotice[]
  readonly next?: string
  readonly total: number
  readonly unavailable: boolean
}
export type RemoteNoticeFrame =
  | RemoteQuotaNotice
  | { readonly type: "notice.added"; readonly notices: readonly RemoteNotice[]; readonly total: number }
  | { readonly type: "notice.removed"; readonly ids: readonly string[]; readonly total: number }
  | { readonly type: "notice.cleared" }
  | { readonly type: "notice.unavailable" }
  | { readonly type: "notice.offline"; readonly at: number }
  | { readonly type: "notice.present"; readonly items: readonly RemoteNoticePresentation[] }

export type RemoteNoticePresentation = { readonly kind: "notice"; readonly notice: RemoteNotice; readonly detail?: RemoteAlertDetail } | { readonly kind: "offline"; readonly at: number } | (RemoteQuota & { readonly kind: "quota" })

/** Frames accepted from a browser connection. */
export type RemoteClientMessage = RemoteRequest | RemoteNoticeRequest | RemoteHeartbeat | RemoteCancel | RemotePriorityHint
/** Frames accepted from a local agent connection. */
export type RemoteAgentMessage = RemoteResponse | RemoteEvent | RemoteEventBatch | RemoteSessions | RemoteStatus | RemoteCompletions | RemoteBlocked | RemoteHeartbeat | RemoteQuotaFrame
/** Frames the relay sends to a browser connection. */
export type RemoteRelayToClient = RemoteResponse | RemoteEvent | RemoteEventBatch | RemoteSessions | RemoteStatus | RemoteHeartbeat | RemoteNoticeFrame
/** Frames the relay sends to a local agent connection. */
export type RemoteRelayToAgent = RemoteRequest | RemoteSubscriptions | RemoteHeartbeat | RemoteCancel | RemotePriority | RemoteQuotaResult

export type ParseResult<T> =
  | { readonly ok: true; readonly value: T }
  | { readonly ok: false; readonly error: RemoteError; readonly id?: string }

export function remoteError(code: RemoteErrorCode, message: string): RemoteError {
  return { code, message }
}

export function requireSession(operation: RemoteOperation): boolean {
  return (remoteSessionOperations as readonly string[]).includes(operation)
}

/** Canonical string a device signs to redeem a one-use challenge. */
export function deviceSignaturePayload(challengeID: string, nonce: string): string {
  return `ycoding-device-v1\n${challengeID}\n${nonce}`
}

export function serializeRequest(request: RemoteRequest): string {
  return JSON.stringify(request)
}

export function serializeCancel(id: string): string {
  return JSON.stringify({ type: "cancel", id })
}

export function serializeResponse(response: RemoteResponse): string {
  return JSON.stringify(response)
}

export function serializeEvent(event: RemoteEvent): string {
  return JSON.stringify(event)
}

export function serializeSessions(sessions: RemoteSessions): string {
  return JSON.stringify(sessions)
}

export function serializeEvents(batch: RemoteEventBatch): string {
  return JSON.stringify({ type: "events", sessionID: batch.sessionID, events: [...batch.events] })
}

export function serializePriority(frame: RemotePriorityHint | RemotePriority): string {
  return "clientID" in frame
    ? JSON.stringify({ type: "priority", clientID: frame.clientID, mode: frame.mode })
    : JSON.stringify({ type: "priority", mode: frame.mode })
}

export function serializeStatus(status: RemoteStatus): string {
  return JSON.stringify(status)
}

export function serializeBlocked(frame: RemoteBlocked): string {
  return JSON.stringify({ type: frame.type, sessionID: frame.sessionID, ...(frame.title === undefined ? {} : { title: frame.title }),
    ...(frame.coordinatorSessionIDs === undefined ? {} : { coordinatorSessionIDs: [...frame.coordinatorSessionIDs] }) })
}

export function serializeCompletions(frame: RemoteCompletions): string {
  return JSON.stringify({
    type: frame.type,
    data: frame.data.map((item) => ({ id: item.id, seq: item.seq, created: item.created, sessionID: item.sessionID, ...(item.title === undefined ? {} : { title: item.title }),
      ...(item.coordinatorSessionIDs === undefined ? {} : { coordinatorSessionIDs: [...item.coordinatorSessionIDs] }),
      ...(item.audience === undefined ? {} : { audience: item.audience }) })),
    more: frame.more,
  })
}

export function serializeSubscriptions(subscriptions: RemoteSubscriptions): string {
  return JSON.stringify({ ...subscriptions, sessionIDs: [...subscriptions.sessionIDs] })
}

export function serializeNoticeFrame(frame: RemoteNoticeFrame): string {
  if (frame.type === "notice.quota") return JSON.stringify({ type: frame.type, ...quotaWire(frame), at: frame.at })
  if (frame.type === "notice.removed") return JSON.stringify({ type: frame.type, ids: [...frame.ids], total: frame.total })
  if (frame.type === "notice.added") return JSON.stringify({ type: frame.type, notices: frame.notices.map(noticeWire), total: frame.total })
  if (frame.type === "notice.offline") return JSON.stringify({ type: frame.type, at: frame.at })
  if (frame.type === "notice.present")
    return JSON.stringify({ type: frame.type, items: frame.items.map((item) => item.kind === "notice"
      ? { kind: item.kind, notice: noticeWire(item.notice), ...(item.detail === undefined ? {} : { detail: alertDetailWire(item.detail) }) }
      : item.kind === "quota" ? { kind: item.kind, ...quotaWire(item) } : { kind: item.kind, at: item.at }) })
  return JSON.stringify({ type: frame.type })
}

function quotaWire(quota: RemoteQuota) {
  return { providerID: quota.providerID, windowID: quota.windowID, milestone: quota.milestone, resetAt: quota.resetAt }
}

export function noticePageValue(page: RemoteNoticePage) {
  return { notices: page.notices.map(noticeWire), ...(page.next === undefined ? {} : { next: page.next }), total: page.total, unavailable: page.unavailable }
}

export function noticeSequence(id: string): number | undefined {
  return noticeIDPattern.test(id) ? Number(id.slice(4)) : undefined
}

export function parseNoticePage(value: unknown): ParseResult<RemoteNoticePage> {
  if (!isRecord(value) || Object.keys(value).some((key) => key !== "notices" && key !== "next" && key !== "total" && key !== "unavailable")) return invalid()
  if (!Array.isArray(value.notices) || value.notices.length > RemoteLimits.noticePageSize || !isCount(value.total) || typeof value.unavailable !== "boolean") return invalid()
  const notices = parseNotices(value.notices)
  if (!notices.ok) return notices
  if (value.next !== undefined && (typeof value.next !== "string" || noticeSequence(value.next) === undefined)) return invalid()
  return { ok: true, value: { notices: notices.value, ...(value.next === undefined ? {} : { next: value.next }), total: value.total, unavailable: value.unavailable } }
}

export function serializeError(id: string, code: RemoteErrorCode, message: string): string {
  return JSON.stringify({ type: "response", id, ok: false, error: { code, message } })
}

export function parseClientMessage(raw: string): ParseResult<RemoteClientMessage> {
  if (raw.length > RemoteLimits.maxClientMessageChars)
    return fail("message_too_large", "Message exceeds the client frame bound")
  const frame = decodeJson(raw)
  if (!frame.ok) return frame
  return parseClientFrame(frame.value)
}

export function parseAgentMessage(raw: string): ParseResult<RemoteAgentMessage> {
  if (raw.length > RemoteLimits.maxAgentMessageChars)
    return fail("message_too_large", "Message exceeds the agent frame bound")
  const frame = decodeJson(raw)
  if (!frame.ok) return frame
  return parseAgentFrame(frame.value)
}

export function parseRelayToClientMessage(raw: string): ParseResult<RemoteRelayToClient> {
  if (raw.length > RemoteLimits.maxAgentMessageChars)
    return fail("message_too_large", "Message exceeds the agent frame bound")
  const frame = decodeJson(raw)
  if (!frame.ok) return frame
  if (isRecord(frame.value) && typeof frame.value.type === "string" && frame.value.type.startsWith("notice.")) return parseNoticeFrame(frame.value)
  const parsed = parseAgentFrame(frame.value)
  if (!parsed.ok) return parsed
  if (parsed.value.type === "completions" || parsed.value.type === "blocked" || parsed.value.type === "quota") return invalid()
  return { ok: true, value: parsed.value }
}

export function isNoticeRequest(message: RemoteClientMessage): message is RemoteNoticeRequest {
  return message.type === "request" && (remoteNoticeOperations as readonly string[]).includes(message.operation)
}

/** Strict parser for the relay control surface received by the local agent. */
export function parseRelayToAgentMessage(raw: string): ParseResult<RemoteRelayToAgent> {
  if (raw.length > RemoteLimits.maxClientMessageChars)
    return fail("message_too_large", "Message exceeds the relay frame bound")
  const frame = decodeJson(raw)
  if (!frame.ok) return frame
  if (!isRecord(frame.value)) return invalid()
  if (frame.value.type === "ping" || frame.value.type === "pong")
    return withOnlyKeys(frame.value, ["type"], { type: frame.value.type })
  if (frame.value.type === "request") return parseRequest(frame.value)
  if (frame.value.type === "cancel") {
    const keys = withOnlyKeys(frame.value, ["type", "id"], frame.value)
    if (!keys.ok) return keys
    const id = requireID(frame.value.id)
    return id.ok ? { ok: true, value: { type: "cancel", id: id.value } } : id
  }
  if (frame.value.type === "subscriptions") return parseSubscriptions(frame.value)
  if (frame.value.type === "quota.result") {
    const keys = withOnlyKeys(frame.value, ["type", ...quotaFields, "status"], frame.value)
    const quota = parseQuota(frame.value)
    return keys.ok && quota && (frame.value.status === "settled" || frame.value.status === "pending")
      ? { ok: true, value: { type: "quota.result", ...quota, status: frame.value.status } }
      : invalid()
  }
  if (frame.value.type === "priority") {
    const keys = withOnlyKeys(frame.value, ["type", "clientID", "mode"], frame.value)
    if (!keys.ok) return keys
    if (!isClientID(frame.value.clientID) || !isPriorityMode(frame.value.mode)) return invalid()
    return { ok: true, value: { type: "priority", clientID: frame.value.clientID, mode: frame.value.mode } }
  }
  return invalid()
}

function parseClientFrame(frame: unknown): ParseResult<RemoteClientMessage> {
  if (!isRecord(frame)) return invalid()
  if (frame.type === "ping" || frame.type === "pong") return withOnlyKeys(frame, ["type"], { type: frame.type })
  if (frame.type === "cancel") {
    const keys = withOnlyKeys(frame, ["type", "id"], frame)
    if (!keys.ok) return keys
    const id = requireID(frame.id)
    return id.ok ? { ok: true, value: { type: "cancel", id: id.value } } : id
  }
  if (frame.type === "priority") {
    const keys = withOnlyKeys(frame, ["type", "mode"], frame)
    if (!keys.ok) return keys
    return isPriorityMode(frame.mode) ? { ok: true, value: { type: "priority", mode: frame.mode } } : invalid()
  }
  if (frame.type !== "request") return invalid()
  if (typeof frame.operation === "string" && (remoteNoticeOperations as readonly string[]).includes(frame.operation)) return parseNoticeRequest(frame)
  return parseRequest(frame)
}

function parseAgentFrame(frame: unknown): ParseResult<RemoteAgentMessage> {
  if (!isRecord(frame)) return invalid()
  if (frame.type === "quota") {
    const keys = withOnlyKeys(frame, ["type", ...quotaFields], frame)
    const quota = parseQuota(frame)
    return keys.ok && quota ? { ok: true, value: { type: "quota", ...quota } } : invalid()
  }
  if (frame.type === "ping" || frame.type === "pong") return withOnlyKeys(frame, ["type"], { type: frame.type })
  if (frame.type === "response") return parseResponse(frame)
  if (frame.type === "event") return parseEvent(frame)
  if (frame.type === "events") return parseEventBatch(frame)
  if (frame.type === "sessions") return parseSessions(frame)
  if (frame.type === "status") return parseStatus(frame)
  if (frame.type === "completions") return parseCompletions(frame)
  if (frame.type === "blocked") return parseBlocked(frame)
  return invalid()
}

function parseCoordinatorSessionIDs(value: unknown): readonly string[] | undefined | null {
  if (value === undefined) return undefined
  if (!Array.isArray(value) || value.length > 64 || !value.every(isSessionID) || new Set(value).size !== value.length) return null
  return value
}

function parseCompletions(frame: Record<string, unknown>): ParseResult<RemoteCompletions> {
  const keys = withOnlyKeys(frame, ["type", "data", "more"], frame.type)
  if (!keys.ok) return keys
  if (!Array.isArray(frame.data) || frame.data.length > RemoteLimits.maxCompletionBatch || typeof frame.more !== "boolean") return invalid()
  const data: RemoteWorkCompletion[] = []
  for (const item of frame.data) {
    if (!isRecord(item) || Object.keys(item).some((key) => !["id", "seq", "created", "sessionID", "title", "coordinatorSessionIDs", "audience"].includes(key)) ||
      typeof item.id !== "string" || !/^evt_[A-Za-z0-9_-]+$/.test(item.id) || item.id.length > 128 ||
      typeof item.seq !== "number" || !Number.isSafeInteger(item.seq) || item.seq < 1 ||
      typeof item.created !== "number" || !Number.isSafeInteger(item.created) || item.created < 0 ||
      !isSessionID(item.sessionID) || item.sessionID.length > RemoteLimits.maxSessionIDChars ||
      (item.title !== undefined && !isAlertTitle(item.title))) return invalid()
    const coordinatorSessionIDs = parseCoordinatorSessionIDs(item.coordinatorSessionIDs)
    if (coordinatorSessionIDs === null) return invalid()
    data.push({ id: item.id, seq: item.seq, created: item.created, sessionID: item.sessionID, ...(isAlertTitle(item.title) ? { title: item.title } : {}),
      ...(coordinatorSessionIDs === undefined ? {} : { coordinatorSessionIDs }),
      ...noticeAudience(item.audience) })
  }
  if (new Set(data.map((item) => item.sessionID)).size !== data.length) return invalid()
  return { ok: true, value: { type: "completions", data, more: frame.more } }
}

function parseBlocked(frame: Record<string, unknown>): ParseResult<RemoteBlocked> {
  const keys = withOnlyKeys(frame, ["type", "sessionID", "title", "coordinatorSessionIDs"], frame.type)
  if (!keys.ok) return keys
  const sessionID = frame.sessionID
  const coordinatorSessionIDs = parseCoordinatorSessionIDs(frame.coordinatorSessionIDs)
  if (!isSessionID(sessionID) || sessionID.length > RemoteLimits.maxSessionIDChars || (frame.title !== undefined && !isAlertTitle(frame.title)) || coordinatorSessionIDs === null) return invalid()
  return { ok: true, value: { type: "blocked", sessionID, ...(isAlertTitle(frame.title) ? { title: frame.title } : {}),
    ...(coordinatorSessionIDs === undefined ? {} : { coordinatorSessionIDs }) } }
}

function parseRequest(frame: Record<string, unknown>): ParseResult<RemoteRequest> {
  const id = requireID(frame.id)
  if (!id.ok) return id
  const failRequest = (code: RemoteErrorCode, message: string): { readonly ok: false; readonly error: RemoteError; readonly id: string } =>
    ({ ok: false, error: { code, message }, id: id.value })
  const keys = withOnlyKeys(frame, ["type", "id", "operation", "sessionID", "input"], frame.type)
  if (!keys.ok) return keys
  if (typeof frame.operation !== "string" || !isOperation(frame.operation))
    return failRequest("unknown_operation", "Unknown operation")
  const operation = frame.operation
  if (frame.sessionID !== undefined && !isSessionID(frame.sessionID)) return invalid()
  if (requireSession(operation) && frame.sessionID === undefined)
    return failRequest("session_required", "Operation requires a session")
  if (operation === "usage.forecast" && (!isRecord(frame.input) ||
    (frame.input.localScope === "location") !== (frame.sessionID !== undefined)))
    return failRequest("invalid_message", "Forecast scope requires a backend-resolved Session Location or an unscoped backend")
  if ((operation.startsWith("provider.auth.") || operation.startsWith("coordination.") || operation === "dots.get" || operation === "dots.set" || operation === "dots.attach" || operation === "dots.detach" || operation === "dots.remove" || operation === "session.status" || operation === "workspace.catalog" || operation === "workspace.file.find" ||
    operation === "usage.providers" || operation === "usage.summary" || operation === "usage.report" || operation === "usage.dashboard" ||
    operation === "incident.report" || operation === "incident.recent" ||
    operation === "machine.update.get" || operation === "integration.switches.get" || operation === "integration.switches.set" ||
    operation === "agent.settings.get" || operation === "agent.settings.set" ||
    operation === "machine.keepAwake.get" || operation === "machine.keepAwake.set" ||
    operation === "machine.autonomyDefaults.get" || operation === "machine.autonomyDefaults.set" ||
    operation === "machine.telemetry.consent.get" || operation === "machine.telemetry.consent.set" ||
    operation === "machine.latency.append" || operation === "machine.latency.list") && frame.sessionID !== undefined)
    return failRequest("invalid_message", "Global operation does not accept a session")
  if (frame.input !== undefined && !isRecord(frame.input)) return invalid()
  if (!validOperationInput(operation, frame.input)) return failRequest("invalid_message", "Input does not match the remote operation")
  if (operation === "session.family.activity" && isRecord(frame.input) && Array.isArray(frame.input.sessionIDs) && frame.input.sessionIDs.includes(frame.sessionID))
    return failRequest("invalid_message", "A family member cannot repeat the parent")
  return {
    ok: true,
    value:
      frame.input === undefined
        ? { type: "request", id: id.value, operation, ...(frame.sessionID === undefined ? {} : { sessionID: frame.sessionID }) }
        : {
            type: "request",
            id: id.value,
            operation,
            ...(frame.sessionID === undefined ? {} : { sessionID: frame.sessionID }),
            input: frame.input,
          },
  }
}

function validUsageReportInput(input: unknown, sessionScoped = false): boolean {
  if (!isRecord(input) || typeof input.group !== "string" || !["model", "hour", "day", "month", "session", "project", "agent", "provider", "provider-profile-model", "provider-model", "model-id", "profile", "prompt", "task", "source"].includes(input.group) ||
    Object.keys(input).some((key) => !["group", "timeZone", "from", "to", "offset", "limit", "sort", "order", "providerID", "profile", "modelID", "selectedEffort", ...(sessionScoped ? ["scope"] : [])].includes(key))) return false
  if (input.scope !== undefined && input.scope !== "session" && input.scope !== "subtree") return false
  const integer = (value: unknown, minimum: number, maximum: number) => value === undefined ||
    (typeof value === "number" && Number.isSafeInteger(value) && value >= minimum && value <= maximum)
  return integer(input.from, 0, Number.MAX_SAFE_INTEGER) && integer(input.to, 0, Number.MAX_SAFE_INTEGER) &&
    [input.providerID, input.profile, input.modelID, input.selectedEffort].every((value) => value === undefined || validName(value)) &&
    (input.timeZone === undefined || typeof input.timeZone === "string" && input.timeZone.length > 0 && input.timeZone.length <= 128) &&
    integer(input.offset, 0, Number.MAX_SAFE_INTEGER) && integer(input.limit, 1, 200) &&
    (input.from === undefined || input.to === undefined || (typeof input.from === "number" && typeof input.to === "number" && input.from < input.to)) &&
    (input.sort === undefined || (typeof input.sort === "string" && ["key", "tokens", "cost", "steps", "input", "output", "reasoning", "cacheRead", "cacheWrite"].includes(input.sort))) &&
    (input.order === undefined || input.order === "asc" || input.order === "desc")
}

function validTranscriptClaims(input: unknown): boolean {
  return isRecord(input) && Object.keys(input).every((key) => ["sourceEpoch", "rows", "segments"].includes(key)) &&
    (input.sourceEpoch === undefined || typeof input.sourceEpoch === "string" && input.sourceEpoch.length > 0 && input.sourceEpoch.length <= 256) &&
    (input.rows === undefined || Array.isArray(input.rows) && input.rows.length <= 100 && input.rows.every((row) => isRecord(row) &&
      Object.keys(row).every((key) => ["messageID", "revision", "encodedBytes"].includes(key)) && typeof row.messageID === "string" && row.messageID.length > 0 && row.messageID.length <= 128 &&
      typeof row.revision === "string" && /^[\x21-\x7e]{1,64}$/.test(row.revision) &&
      (row.encodedBytes === undefined || typeof row.encodedBytes === "number" && Number.isSafeInteger(row.encodedBytes) &&
        row.encodedBytes >= 1 && row.encodedBytes <= 67_108_864))) &&
    (input.segments === undefined || Array.isArray(input.segments) && input.segments.length <= 512 &&
      input.segments.every((segment) => typeof segment === "string" && /^[a-f0-9]{64}$/.test(segment)))
}

function validOperationInput(operation: RemoteOperation, input: unknown): boolean {
  if (operation === "mcp.app.view") return isRecord(input) && Object.keys(input).length === 2 &&
    typeof input.messageID === "string" && input.messageID.length <= 128 && /^msg_[A-Za-z0-9_-]+$/.test(input.messageID) &&
    typeof input.callID === "string" && input.callID.length >= 1 && input.callID.length <= 256 && !/[\u0000-\u001f\u007f]/.test(input.callID)
  if (operation === "mcp.app.call") return isRecord(input) && Object.keys(input).every((key) => ["messageID", "callID", "tool", "arguments"].includes(key)) &&
    typeof input.messageID === "string" && input.messageID.length <= 128 && /^msg_[A-Za-z0-9_-]+$/.test(input.messageID) &&
    typeof input.callID === "string" && input.callID.length >= 1 && input.callID.length <= 256 && !/[\u0000-\u001f\u007f]/.test(input.callID) &&
    typeof input.tool === "string" && input.tool.length >= 1 && input.tool.length <= 256 && !/[\u0000-\u001f\u007f]/.test(input.tool) &&
    (input.arguments === undefined || isRecord(input.arguments))
  if (operation === "mcp.app.resource") return isRecord(input) && Object.keys(input).length === 3 &&
    typeof input.messageID === "string" && input.messageID.length <= 128 && /^msg_[A-Za-z0-9_-]+$/.test(input.messageID) &&
    typeof input.callID === "string" && input.callID.length >= 1 && input.callID.length <= 256 && !/[\u0000-\u001f\u007f]/.test(input.callID) &&
    typeof input.uri === "string" && input.uri.length >= 1 && input.uri.length <= 2048 && !/[\u0000-\u001f\u007f]/.test(input.uri)
  if (operation === "session.interrupt") return input === undefined || isRecord(input) &&
    Object.keys(input).every((key) => key === "signalOnly" && typeof input.signalOnly === "boolean" ||
      key === "expectedExecutionID" && input.signalOnly === true && typeof input.expectedExecutionID === "string" &&
      input.expectedExecutionID.length > 0 && input.expectedExecutionID.length <= 128)
  if (operation === "session.interaction.status" || operation === "session.interaction.detail" || operation === "session.interaction.capabilities") return input === undefined
  if (operation === "session.interaction.control") return isRecord(input) && isInteractionGeneration(input.generation) &&
    Object.keys(input).every((key) => ["generation", "action", "text", "source"].includes(key)) &&
    (input.action === "steer"
      ? typeof input.text === "string" && input.text.length >= 1 && input.text.length <= 4096 && !/[\u0000-\u001f\u007f]/.test(input.text) &&
        (input.source === undefined || input.source === "typed" || input.source === "spoken")
      : (input.action === "pause" || input.action === "stop_action") && input.text === undefined && input.source === undefined)
  if (operation === "session.interaction.preview" || operation === "session.interaction.stop" || operation === "session.interaction.resume")
    return isRecord(input) && Object.keys(input).length === 1 && isInteractionGeneration(input.generation)
  if (operation === "dots.get") return input === undefined
  if (operation === "dots.set") return isRecord(input) && Object.keys(input).length === 2 &&
    typeof input.enabled === "boolean" && typeof input.expectedRevision === "number" &&
    Number.isSafeInteger(input.expectedRevision) && input.expectedRevision >= 0
  if (operation === "dots.attach") return isRecord(input) && Object.keys(input).every((key) => key === "replaceOthers" || key === "expectedTarget") && typeof input.replaceOthers === "boolean" &&
    (input.expectedTarget === undefined || readDotsComputerTarget(input.expectedTarget) !== null)
  if (operation === "dots.detach" || operation === "dots.remove") return input === undefined || isRecord(input) && Object.keys(input).every((key) => key === "expectedTarget") &&
    (input.expectedTarget === undefined || readDotsComputerTarget(input.expectedTarget) !== null)
  if (operation === "session.remove") return input === undefined || isRecord(input) &&
    Object.keys(input).every((key) => key === "commandID" && typeof input.commandID === "string" && input.commandID.length > 0 && input.commandID.length <= 128)
  if (operation === "session.fork") return input === undefined || isRecord(input) &&
    Object.keys(input).every((key) => key === "messageID") &&
    validSessionForkMessageID(input.messageID)
  if (operation === "session.rename") return isRecord(input) &&
    Object.keys(input).length === 1 &&
    validSessionRenameTitle(input.title)
  if (operation === "session.relocate") return isRecord(input) &&
    Object.keys(input).length === 1 &&
    validSessionRelocateWorkspaceID(input.workspaceID)
  if (operation.startsWith("coordination.")) return validCoordinationInput(operation, input)
  if (operation === "session.list") return input === undefined || isRecord(input) &&
    (input.status === undefined || input.status === "waiting" || input.status === "running" || input.status === "idle") &&
    (input.background === undefined || input.background === "include" || input.background === "exclude") &&
    (input.around === undefined && input.before === undefined || isSessionID(input.around) && input.order === "active" && input.cursor === undefined &&
      (input.limit === undefined || typeof input.limit === "number" && Number.isSafeInteger(input.limit) && input.limit >= 1 && input.limit <= RemoteLimits.maxSessionListPage) &&
      (input.before === undefined || typeof input.before === "number" && Number.isSafeInteger(input.before) && input.before >= 0 && input.before < (typeof input.limit === "number" ? input.limit : 50)))
  if (operation.startsWith("provider.auth.")) return parseProviderAuthInput(operation, input) !== undefined
  if (operation === "machine.latency.append") return isRecord(input) && Object.keys(input).length === 1 &&
    Array.isArray(input.samples) && input.samples.length >= 1 && input.samples.length <= RemoteLimits.maxLatencyBatch &&
    input.samples.every(isRemoteLatencySample)
  if (operation === "machine.latency.list") return input === undefined || isRecord(input) &&
    Object.keys(input).every((key) => key === "limit" || key === "before") &&
    (input.limit === undefined || typeof input.limit === "number" && Number.isSafeInteger(input.limit) && input.limit >= 1 && input.limit <= RemoteLimits.maxLatencyPage) &&
    (input.before === undefined || typeof input.before === "string" && input.before.length > 0 && input.before.length <= 256)
  if (operation === "machine.update.get") return input === undefined
  if (operation === "agent.settings.get") return input === undefined
  if (operation === "agent.settings.set") return isRecord(input) && Object.keys(input).length > 0 &&
    Object.entries(input).every(([key, value]) => key === "defaultAgent"
      ? typeof value === "string" && value.trim().length > 0 && value.length <= 128
      : (key === "skills" || key === "memory") && typeof value === "boolean")
  if (operation === "integration.switches.get") return input === undefined
  if (operation === "integration.switches.set") return isRecord(input) && Object.keys(input).length > 0 &&
    Object.entries(input).every(([key, value]) => (key === "plugins" || key === "mcpServers") && typeof value === "boolean")
  if (operation === "machine.keepAwake.get") return input === undefined
  if (operation === "machine.keepAwake.set") return isRecord(input) && typeof input.enabled === "boolean" && Object.keys(input).length === 1
  if (operation === "machine.autonomyDefaults.get") return input === undefined || isRecord(input) && input.includeExecution === true && Object.keys(input).length === 1
  if (operation === "machine.autonomyDefaults.set") return isRecord(input) && Object.keys(input).length > 0 &&
    Object.entries(input).every(([key, value]) => key === "execution"
      ? value === "sandboxed" || value === "full_access"
      : key === "includeExecution" ? value === true : ["permissions", "guardrails", "answers"].includes(key) && ["manual", "approve_for_me", "auto"].includes(value as string))
  if (operation === "machine.telemetry.consent.get") return input === undefined
  if (operation === "machine.telemetry.consent.set") return isRecord(input) && typeof input.enabled === "boolean" && input.noticeVersion === 1 && Object.keys(input).length === 2
  if (operation === "session.capturedChanges.list") return input === undefined || isRecord(input) && typeof input.cursor === "string" && input.cursor.length > 0 && input.cursor.length <= 256 && Object.keys(input).length === 1
  if (operation === "session.compaction.list") return input === undefined || isRecord(input) &&
    (input.before === undefined || typeof input.before === "string" && input.before.length > 0 && input.before.length <= 256) &&
    (input.limit === undefined || typeof input.limit === "number" && Number.isSafeInteger(input.limit) && input.limit >= 1 && input.limit <= 100) &&
    Object.keys(input).every((key) => key === "before" || key === "limit")
  if (operation === "session.compact") return isRecord(input) && typeof input.id === "string" &&
    /^cmp_[A-Za-z0-9_-]+$/.test(input.id) && input.id.length <= 128 &&
    (input.returnOnAdmission === undefined || input.returnOnAdmission === true) &&
    Object.keys(input).every((key) => key === "id" || key === "returnOnAdmission")
  if (operation === "session.snapshot") return input === undefined || (isRecord(input) &&
    typeof input.limit === "number" && Number.isSafeInteger(input.limit) && input.limit >= 1 && input.limit <= 200 &&
    (input.before === undefined || (typeof input.before === "string" && input.before.length > 0 && input.before.length <= 256)) &&
    (input.knownHead === undefined || typeof input.knownHead === "string" && input.knownHead.length <= 256) &&
    (input.transcript === undefined || validTranscriptClaims(input.transcript)) &&
    [input.after, input.around, input.search].every((value) => value === undefined || typeof value === "string" && value.length > 0 && value.length <= 256) &&
    (input.oldest === undefined || input.oldest === true) &&
    [input.maxBytes, input.maxRowBytes].every((value) => value === undefined || typeof value === "number" && Number.isSafeInteger(value) && value >= 65_536 && value <= 67_108_864) &&
    Object.keys(input).every((key) => ["limit", "before", "after", "around", "oldest", "search", "knownHead", "transcript", "maxBytes", "maxRowBytes"].includes(key)))
  if (operation === "session.file.read" || operation === "session.file.open") return isRecord(input) && typeof input.path === "string" && input.path.length > 0 && input.path.length <= 4096 && Object.keys(input).length === 1
  if (operation === "session.artifact.read") return isRecord(input) &&
    Object.keys(input).every((key) => ["path", "resource", "offset", "length", "artifactID", "expectedRevision"].includes(key)) &&
    typeof input.path === "string" && input.path.length > 0 && input.path.length <= 4096 &&
    (input.resource === undefined || typeof input.resource === "string" && input.resource.length > 0 && input.resource.length <= 4096) &&
    typeof input.offset === "number" && Number.isSafeInteger(input.offset) && input.offset >= 0 &&
    typeof input.length === "number" && Number.isSafeInteger(input.length) && input.length >= 0 && input.length <= 1_048_576 &&
    (input.artifactID === undefined || typeof input.artifactID === "string" && input.artifactID.length > 0 && input.artifactID.length <= 512) &&
    (input.expectedRevision === undefined || typeof input.expectedRevision === "string" && input.expectedRevision.length > 0 && input.expectedRevision.length <= 256)
  if (operation === "session.artifact.resolve") return isRecord(input) &&
    Object.keys(input).every((key) => ["path", "artifactID", "subpath"].includes(key)) &&
    (input.path !== undefined || input.artifactID !== undefined) &&
    (input.path === undefined || typeof input.path === "string" && input.path.length > 0 && input.path.length <= 4096) &&
    (input.artifactID === undefined || typeof input.artifactID === "string" && input.artifactID.length > 0 && input.artifactID.length <= 512) &&
    (input.subpath === undefined || typeof input.subpath === "string" && input.subpath.length > 0 && input.subpath.length <= 4096)
  if (operation === "session.artifact.list") return isRecord(input) &&
    Object.keys(input).every((key) => ["artifactID", "path", "subpath", "filter", "kind", "cursor", "limit"].includes(key)) &&
    (input.path !== undefined || input.artifactID !== undefined) &&
    (input.artifactID === undefined || typeof input.artifactID === "string" && input.artifactID.length > 0 && input.artifactID.length <= 512) &&
    (input.path === undefined || typeof input.path === "string" && input.path.length > 0 && input.path.length <= 4096) &&
    (input.subpath === undefined || typeof input.subpath === "string" && input.subpath.length > 0 && input.subpath.length <= 4096) &&
    (input.filter === undefined || typeof input.filter === "string" && input.filter.length > 0 && input.filter.length <= 256) &&
    (input.kind === undefined || typeof input.kind === "string" && input.kind.length > 0 && input.kind.length <= 32) &&
    (input.cursor === undefined || typeof input.cursor === "string" && input.cursor.length > 0 && input.cursor.length <= 512) &&
    (input.limit === undefined || typeof input.limit === "number" && Number.isSafeInteger(input.limit) && input.limit >= 1 && input.limit <= 200)
  if (operation === "session.attachment.read") return isRecord(input) && typeof input.digest === "string" &&
    /^[0-9a-f]{64}$/.test(input.digest) && Object.keys(input).length === 1
  if (operation === "session.pending.edit") return isRecord(input) && typeof input.messageID === "string" &&
    /^msg_[A-Za-z0-9_-]+$/.test(input.messageID) && input.messageID.length <= 128 &&
    typeof input.expectedRevision === "number" && Number.isSafeInteger(input.expectedRevision) && input.expectedRevision >= 0 &&
    typeof input.text === "string" && input.text.trim().length > 0 && Object.keys(input).length === 3
  if (operation === "session.pending.remove" || operation === "session.pending.steer" || operation === "session.message.delete") return isRecord(input) && typeof input.messageID === "string" &&
    /^msg_[A-Za-z0-9_-]+$/.test(input.messageID) && input.messageID.length <= 128 && Object.keys(input).length === 1
  if (operation === "session.message.rate") return isRecord(input) && typeof input.messageID === "string" &&
    /^msg_[A-Za-z0-9_-]+$/.test(input.messageID) && input.messageID.length <= 128 &&
    (input.rating === undefined || input.rating === "up" || input.rating === "down") &&
    Object.keys(input).every((key) => key === "messageID" || key === "rating")
  if (operation === "session.scenario.save") return isRecord(input) && typeof input.messageID === "string" &&
    /^msg_[A-Za-z0-9_-]+$/.test(input.messageID) && input.messageID.length <= 128 &&
    Number.isInteger(input.part) && (input.part as number) >= 0 && (input.part as number) <= 255 &&
    typeof input.blockID === "string" && input.blockID.length >= 1 && input.blockID.length <= 128 &&
    typeof input.scenarioID === "string" && input.scenarioID.length >= 1 && input.scenarioID.length <= 128 &&
    (input.action === "save" || input.action === "fork" || input.action === "restore") &&
    (input.from === undefined || typeof input.from === "string" && input.from.length >= 1 && input.from.length <= 128) &&
    typeof input.label === "string" && input.label.length <= 64 &&
    Number.isInteger(input.revision) && (input.revision as number) >= 0 && (input.revision as number) <= 4294967295 &&
    (input.content === undefined || typeof input.content === "string" && input.content.length <= 16384) &&
    (input.expectedHead === undefined || Number.isInteger(input.expectedHead) && (input.expectedHead as number) >= 0) &&
    Object.keys(input).every((key) => ["messageID", "part", "blockID", "scenarioID", "action", "from", "label", "revision", "content", "expectedHead"].includes(key))
  if (operation === "session.scenario.list") return isRecord(input) &&
    (input.messageID === undefined || typeof input.messageID === "string" && /^msg_[A-Za-z0-9_-]+$/.test(input.messageID)) &&
    (input.limit === undefined || Number.isInteger(input.limit) && (input.limit as number) >= 1 && (input.limit as number) <= 256) &&
    Object.keys(input).every((key) => key === "messageID" || key === "limit")
  if (operation === "session.regenerate") return isRecord(input) && typeof input.messageID === "string" &&
    /^msg_[A-Za-z0-9_-]+$/.test(input.messageID) && input.messageID.length <= 128 && Object.keys(input).length === 1
  if (operation === "session.revert.stage") return isRecord(input) && typeof input.messageID === "string" &&
    /^msg_[A-Za-z0-9_-]+$/.test(input.messageID) && input.messageID.length <= 128 &&
    (input.staged === undefined || input.staged === "" || typeof input.staged === "string" && /^msg_[A-Za-z0-9_-]+$/.test(input.staged) && input.staged.length <= 128) &&
    (input.files === undefined || typeof input.files === "boolean") &&
    Object.keys(input).every((key) => key === "messageID" || key === "staged" || key === "files")
  if (operation === "session.revert.clear") return input === undefined || isRecord(input) && typeof input.staged === "string" &&
    /^msg_[A-Za-z0-9_-]+$/.test(input.staged) && input.staged.length <= 128 && Object.keys(input).length === 1
  if (operation === "session.permission.list") return input === undefined || isRecord(input) && typeof input.family === "boolean" && Object.keys(input).length === 1
  if (operation === "vcs.branch") return input === undefined
  if (operation === "vcs.diff") return isRecord(input) && (input.mode === "working" || input.mode === "branch") &&
    (input.context === undefined || typeof input.context === "number" && Number.isSafeInteger(input.context) && input.context >= 0 && input.context <= 1000) &&
    Object.keys(input).every((key) => key === "mode" || key === "context")
  if (operation === "session.message.stream") return isRecord(input) && typeof input.messageID === "string" &&
    /^msg_[A-Za-z0-9_-]+$/.test(input.messageID) && input.messageID.length <= 128 && Object.keys(input).length === 1
  if (operation === "session.attachment.upload")
    return isRecord(input) && typeof input.uploadID === "string" && /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(input.uploadID) &&
      typeof input.index === "number" && Number.isSafeInteger(input.index) && input.index >= 0 && input.index < RemoteLimits.maxAttachmentChunks && typeof input.last === "boolean" &&
      typeof input.data === "string" && input.data.length > 0 && input.data.length <= RemoteLimits.maxAttachmentChunkChars &&
      /^(?:[A-Za-z0-9+/]{4})*(?:[A-Za-z0-9+/]{2}==|[A-Za-z0-9+/]{3}=)?$/.test(input.data) &&
      (input.last || !input.data.endsWith("=")) &&
      Object.keys(input).every((key) => key === "uploadID" || key === "index" || key === "last" || key === "data")
  if (operation === "usage.summary") return input === undefined
  if (operation === "usage.providers") return input === undefined || (isRecord(input) &&
    Object.keys(input).every((key) => key === "refresh") && (input.refresh === undefined || typeof input.refresh === "boolean"))
  if (operation === "usage.forecast") return isRecord(input) && Object.keys(input).length === 1 &&
    (input.localScope === "backend" || input.localScope === "location")
  if (operation === "incident.report") {
    if (!isRecord(input) || (input.group !== "model" && input.group !== "agent") ||
      !Object.keys(input).every((key) => ["group", "from", "to", "offset", "limit"].includes(key))) return false
    const integer = (value: unknown, minimum: number, maximum: number) => value === undefined ||
      (typeof value === "number" && Number.isSafeInteger(value) && value >= minimum && value <= maximum)
    return integer(input.from, 0, Number.MAX_SAFE_INTEGER) && integer(input.to, 0, Number.MAX_SAFE_INTEGER) &&
      integer(input.offset, 0, Number.MAX_SAFE_INTEGER) && integer(input.limit, 1, 200) &&
      (typeof input.from !== "number" || typeof input.to !== "number" || input.from <= input.to)
  }
  if (operation === "incident.recent") return isRecord(input) && validName(input.provider) && validName(input.model) &&
    (input.agent === undefined || validName(input.agent)) &&
    (input.limit === undefined || (typeof input.limit === "number" && Number.isSafeInteger(input.limit) && input.limit >= 1 && input.limit <= 50)) &&
    Object.keys(input).every((key) => key === "provider" || key === "model" || key === "agent" || key === "limit")
  if (operation === "incident.guidance" || operation === "incident.guidance.clear") return isRecord(input) &&
    validName(input.provider) && validName(input.model) && Object.keys(input).length === 2
  if (operation === "session.promptCosts" || operation === "session.taskCosts") {
    const key = operation === "session.promptCosts" ? "inputIDs" : "sessionIDs"
    if (!isRecord(input) || Object.keys(input).length !== 1 || !Array.isArray(input[key])) return false
    const ids = input[key]
    return ids.length >= 1 && ids.length <= 100 && new Set(ids).size === ids.length &&
      ids.every((id) => typeof id === "string" && id.length <= 128 &&
        (operation === "session.promptCosts" ? /^msg_[A-Za-z0-9_-]+$/.test(id) : isSessionID(id)))
  }
  if (operation === "usage.dashboard") return isRecord(input) &&
    Object.keys(input).every((key) => key === "daily" || key === "monthly" || key === "breakdown" || key === "refresh") &&
    (input.refresh === undefined || typeof input.refresh === "boolean") &&
    [input.daily, input.monthly, input.breakdown].every((report) => report === undefined || validUsageReportInput(report))
  if (operation === "usage.report") return validUsageReportInput(input)
  if (operation === "session.usageReport") return validUsageReportInput(input, true)
  if (operation === "workspace.list") return input === undefined || (isRecord(input) && input.sessionsOnly === true && Object.keys(input).length === 1)
  if (operation === "fs.browse") return input === undefined || (isRecord(input) &&
    Object.keys(input).every((key) => key === "directory" || key === "showHidden" || key === "includeFiles") &&
    (input.directory === undefined || (typeof input.directory === "string" && input.directory.length > 0 && input.directory.length <= 4096)) &&
    (input.showHidden === undefined || typeof input.showHidden === "boolean") &&
    (input.includeFiles === undefined || typeof input.includeFiles === "boolean"))
  if (operation === "workspace.open") return isRecord(input) &&
    Object.keys(input).every((key) => key === "directory" || key === "parent" || key === "name" || key === "create") &&
    (input.directory === undefined || (typeof input.directory === "string" && input.directory.length > 0 && input.directory.length <= 4096)) &&
    (input.parent === undefined || (typeof input.parent === "string" && input.parent.length > 0 && input.parent.length <= 4096)) &&
    (input.name === undefined || (typeof input.name === "string" && input.name.length > 0 && input.name.length <= 255)) &&
    (input.create === undefined || typeof input.create === "boolean") &&
    ((typeof input.directory === "string" && input.parent === undefined && input.name === undefined) ||
      (input.directory === undefined && typeof input.parent === "string" && typeof input.name === "string"))
  if (operation === "session.subagent.list") return input === undefined || (isRecord(input) && typeof input.cursor === "string" && input.cursor.length > 0 && input.cursor.length <= 1_024 && Object.keys(input).length === 1)
  if (operation === "session.pin" || operation === "session.unpin" || operation === "session.unarchive") return input === undefined
  if (operation === "session.archive") return input === undefined || (isRecord(input) &&
    Object.keys(input).every((key) => key === "removed") &&
    (input.removed === undefined || typeof input.removed === "boolean"))
  if (operation === "session.subagent.message") return isRecord(input) && isSessionID(input.childID) &&
    typeof input.messageID === "string" && /^msg_[A-Za-z0-9_-]{1,124}$/.test(input.messageID) && typeof input.text === "string" && input.text.trim().length > 0 && input.text.length <= 65_536 &&
    (input.delivery === "steer" || input.delivery === "queue") && Object.keys(input).length === 4
  if (operation === "session.subagent.cancel" || operation === "session.subagent.resume") return isRecord(input) && isSessionID(input.childID) && Object.keys(input).length === 1
  if (operation === "session.subagent.answer") return isRecord(input) && isSessionID(input.childID) && typeof input.questionID === "string" && /^qst_[A-Za-z0-9_-]+$/.test(input.questionID) && input.questionID.length <= 128 &&
    typeof input.text === "string" && input.text.trim().length > 0 && input.text.length <= 8_192 && Object.keys(input).every((key) => key === "childID" || key === "questionID" || key === "text")
  if (operation === "session.team.economics") return isRecord(input) && Object.keys(input).length === 1 && Array.isArray(input.sessionIDs) && input.sessionIDs.length > 0 && input.sessionIDs.length < RemoteLimits.maxFamilyMembers &&
    input.sessionIDs.every((id) => isSessionID(id) && id.length <= RemoteLimits.maxSessionIDChars) && new Set(input.sessionIDs).size === input.sessionIDs.length
  if (operation === "session.team.shell.list") return input === undefined
  if (operation === "session.team.shell.control") return isRecord(input) && typeof input.shellID === "string" && /^sh_[A-Za-z0-9_-]{1,125}$/.test(input.shellID) &&
    (input.action === "stop" || input.action === "remove" || input.action === "restore" || input.action === "restart") && Object.keys(input).length === 2
  if (operation === "session.team.shell.kill") return isRecord(input) && typeof input.shellID === "string" && /^sh_[A-Za-z0-9_-]+$/.test(input.shellID) && input.shellID.length <= 128 && Object.keys(input).length === 1
  if (operation === "session.side-chat.list") return input === undefined || isRecord(input) && typeof input.cursor === "string" && input.cursor.length > 0 && input.cursor.length <= 1_024 && Object.keys(input).length === 1
  if (operation === "session.side-chat.create") return isRecord(input) && isSessionID(input.id) && Object.keys(input).length === 1
  if (operation === "session.family.activity") return isRecord(input) && Object.keys(input).length === 1 && Array.isArray(input.sessionIDs) && input.sessionIDs.length < RemoteLimits.maxFamilyMembers &&
    input.sessionIDs.every((id) => isSessionID(id) && id.length <= RemoteLimits.maxSessionIDChars) && new Set(input.sessionIDs).size === input.sessionIDs.length
  if (operation === "session.status" || operation === "session.catalog" || operation === "session.todo.list") return input === undefined
  if (operation === "workspace.catalog") return isRecord(input) && validWorkspace(input.workspace) && Object.keys(input).length === 1
  if (operation === "session.file.find" || operation === "workspace.file.find")
    return isRecord(input) && (operation !== "workspace.file.find" || validWorkspace(input.workspace)) &&
      typeof input.query === "string" && input.query.length > 0 && input.query.length <= 200 &&
      (input.limit === undefined || (typeof input.limit === "number" && Number.isInteger(input.limit) && input.limit >= 1 && input.limit <= 50)) &&
      Object.keys(input).every((key) => key === "query" || key === "limit" || (operation === "workspace.file.find" && key === "workspace"))
  if (operation === "session.switchModel") return isRecord(input) && Object.keys(input).every((key) => key === "model") && (input.model === undefined || validModel(input.model))
  if (operation === "session.switchAgent") return isRecord(input) && validName(input.agent) && Object.keys(input).length === 1
  if (operation === "session.prediction") return isRecord(input) && predictionMemory(input.memory) &&
    (input.hint === undefined || (typeof input.hint === "string" && input.hint.length <= 2_000)) &&
    Object.keys(input).every((key) => key === "memory" || key === "hint")
  if (operation === "session.promptGenerate") return isRecord(input) && predictionMemory(input.memory) &&
    (input.mode === "start" || input.mode === "steer" || input.mode === "queue" || input.mode === "goal") &&
    typeof input.intent === "string" && input.intent.length <= 4_000 && input.intent.trim().length > 0 &&
    Object.keys(input).every((key) => key === "mode" || key === "intent" || key === "memory")
  if (operation === "session.skills") return input === undefined
  if (operation === "session.resolveSkillConflict") return isRecord(input) && Object.keys(input).length === 2 &&
    typeof input.winner === "string" && typeof input.loser === "string" && input.winner !== input.loser &&
    [input.winner, input.loser].every((id) => validName(id) && id.trim() === id)
  if (operation === "session.skill") return isRecord(input) && validName(input.skill) &&
    (input.id === undefined || (typeof input.id === "string" && /^msg_[A-Za-z0-9_-]+$/.test(input.id) && input.id.length <= 128)) &&
    (input.resume === undefined || typeof input.resume === "boolean") &&
    Object.keys(input).every((key) => key === "skill" || key === "id" || key === "resume")
  if (operation === "session.prompt") return input === undefined || isRecord(input) &&
    Object.keys(input).every((key) => ["id", "text", "textUpload", "files", "agents", "delivery", "resume", "skills"].includes(key)) &&
    (input.textUpload === undefined || typeof input.textUpload === "string" && /^ycoding-upload:\/\/[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(input.textUpload)) &&
    (input.skills === undefined || Array.isArray(input.skills) && input.skills.length <= RemoteLimits.maxPromptSkills &&
      input.skills.every((id: unknown) => validName(id) && typeof id === "string" && id.trim().length > 0))
  if (operation === "session.command") return isRecord(input) && typeof input.command === "string" && input.command.length > 0 &&
    Object.keys(input).every((key) => ["id", "command", "arguments", "files", "agents", "delivery"].includes(key))
  if (operation !== "session.create") return true
  if (!isRecord(input)) return false
  const directory = input.directory
  const validDirectory = isSessionDirectoryPath(directory)
  const validPlacement = input.scope === "standalone"
    ? input.workspace === undefined && directory === undefined
    : (input.scope === undefined || input.scope === "bound") && (directory === undefined ? validWorkspace(input.workspace) : input.workspace === undefined && validDirectory)
  if (
    !isSessionID(input.id) ||
    !validPlacement ||
    (input.agent !== undefined && !validName(input.agent)) ||
    (input.model !== undefined && !validModel(input.model)) ||
    (input.title !== undefined && !isSessionTitle(input.title))
  )
    return false
  return Object.keys(input).every((key) => ["id", "scope", "workspace", "directory", "agent", "model", "title"].includes(key))
}

function coordinationKeys(value: Record<string, unknown>, keys: readonly string[]): boolean {
  return Object.keys(value).every((key) => keys.includes(key))
}

function coordinationInt(value: unknown, minimum: number, maximum: number): boolean {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= minimum && value <= maximum
}

function coordinationText(value: unknown, maximum: number): boolean {
  return typeof value === "string" && value.length >= 1 && value.length <= maximum
}

function coordinationID(value: unknown, prefix: string): boolean {
  return typeof value === "string" && value.length > prefix.length && value.length <= 96 && value.startsWith(prefix) && /^[A-Za-z0-9_-]+$/.test(value.slice(prefix.length))
}

function coordinationTexts(value: unknown, maxItems: number, maxChars: number): boolean {
  return Array.isArray(value) && value.length <= maxItems && value.every((item) => coordinationText(item, maxChars))
}

function validCoordinationDelegated(value: unknown): boolean {
  if (!isRecord(value) || !coordinationKeys(value, ["categories", "actions", "resources", "expiresAt"])) return false
  return Array.isArray(value.categories) && value.categories.length <= 3 &&
    value.categories.every((category) => category === "question" || category === "permission" || category === "review") &&
    (value.actions === undefined || coordinationTexts(value.actions, 32, 512)) &&
    (value.resources === undefined || coordinationTexts(value.resources, 32, 512)) &&
    (value.expiresAt === undefined || coordinationInt(value.expiresAt, 0, Number.MAX_SAFE_INTEGER))
}

function validCoordinationSettings(value: unknown): boolean {
  if (!isRecord(value) || !coordinationKeys(value, ["concurrency", "delegatedDecisions"])) return false
  return (value.concurrency === null || coordinationInt(value.concurrency, 1, Number.MAX_SAFE_INTEGER)) &&
    (value.delegatedDecisions === undefined || validCoordinationDelegated(value.delegatedDecisions))
}

function validMemberSessionIDs(value: unknown): boolean {
  return Array.isArray(value) && value.length <= 64 && value.every(isSessionID)
}

function validCoordinationInput(operation: RemoteOperation, input: unknown): boolean {
  if (operation === "coordination.settings" || operation === "coordination.list") return input === undefined
  if (!isRecord(input)) return false
  if (operation === "coordination.create")
    return coordinationKeys(input, ["name", "masterSessionID", "memberSessionIDs"]) && coordinationText(input.name, 120) &&
      isSessionID(input.masterSessionID) && validMemberSessionIDs(input.memberSessionIDs)
  if (!coordinationID(input.groupID, "cgrp_")) return false
  if (operation === "coordination.get" || operation === "coordination.delete" || operation === "coordination.board")
    return coordinationKeys(input, ["groupID"])
  if (operation === "coordination.continuity")
    return coordinationKeys(input, ["groupID", "sinceRevision"]) &&
      (input.sinceRevision === undefined || typeof input.sinceRevision === "string")
  if (operation === "coordination.attach")
    return coordinationKeys(input, ["groupID", "sessionID", "ownerSessionID"]) && isSessionID(input.sessionID) &&
      (input.ownerSessionID === undefined || isSessionID(input.ownerSessionID))
  if (operation === "coordination.detach")
    return coordinationKeys(input, ["groupID", "sessionID"]) && isSessionID(input.sessionID)
  if (operation === "coordination.recipients.get")
    return coordinationKeys(input, ["groupID"])
  if (operation === "coordination.recipients.set")
    return coordinationKeys(input, ["groupID", "scope", "categories", "machine", "master", "excludedSubscriptionIDs"]) &&
      (input.scope === "all" || input.scope === "master") &&
      Array.isArray(input.categories) && input.categories.every((value) => value === "question" || value === "permission" || value === "completion" || value === "failure") &&
      typeof input.machine === "boolean" && typeof input.master === "boolean" &&
      Array.isArray(input.excludedSubscriptionIDs) && input.excludedSubscriptionIDs.length <= 64 && input.excludedSubscriptionIDs.every(isPushSubscriptionID)
  if (operation === "coordination.update")
    return coordinationKeys(input, ["groupID", "revision", "name", "masterSessionID", "memberSessionIDs", "settings"]) &&
      coordinationInt(input.revision, 0, Number.MAX_SAFE_INTEGER) &&
      (input.name === undefined || coordinationText(input.name, 120)) &&
      (input.masterSessionID === undefined || isSessionID(input.masterSessionID)) &&
      (input.memberSessionIDs === undefined || validMemberSessionIDs(input.memberSessionIDs)) &&
      (input.settings === undefined || validCoordinationSettings(input.settings))
  return false
}

export type RemoteCoordinationDelegatedDecisions = { readonly categories: readonly ("question" | "permission" | "review")[]; readonly actions?: readonly string[]; readonly resources?: readonly string[]; readonly expiresAt?: number }
export type RemoteCoordinationSettings = { readonly enabled: boolean; readonly categories: readonly ("question" | "permission" | "review")[]; readonly actions?: readonly string[]; readonly resources?: readonly string[]; readonly expiresAt?: number }
export type RemoteCoordinationGroupSettings = { readonly concurrency: number | null; readonly delegatedDecisions?: RemoteCoordinationDelegatedDecisions }
export type RemoteCoordinationMemberState = "idle" | "running" | "waiting" | "failed"
export type RemoteCoordinationPendingRequest = { readonly kind: "question" | "permission" | "review"; readonly requestID: string; readonly fingerprint: string; readonly summary: string }
export type RemoteCoordinationParticipant = { readonly sessionID: string; readonly title: string; readonly location: { readonly directory: string; readonly workspaceID?: string }; readonly state: RemoteCoordinationMemberState; readonly lastActivity: number; readonly pending: readonly RemoteCoordinationPendingRequest[]; readonly drivenBy?: { readonly sessionID: string; readonly title: string } }
export type RemoteCoordinationGroupSummary = { readonly id: string; readonly name: string; readonly revision: number; readonly active: boolean; readonly pausedReason?: "interrupted" | "restart"; readonly masterSessionID: string; readonly memberCount: number; readonly settings: RemoteCoordinationGroupSettings; readonly time: { readonly created: number; readonly updated: number } }
export type RemoteCoordinationGroup = Omit<RemoteCoordinationGroupSummary, "masterSessionID" | "memberCount"> & { readonly master: RemoteCoordinationParticipant; readonly members: readonly RemoteCoordinationParticipant[] }

let telemetryRequestOperations: ReadonlySet<string> | undefined

export function isRemoteLatencySample(value: unknown): value is RemoteLatencySample {
  if (!isRecord(value) || typeof value.at !== "string" || value.at.length !== 24 ||
    !Number.isFinite(Date.parse(value.at)) || new Date(value.at).toISOString() !== value.at) return false
  const duration = (input: unknown) => typeof input === "number" && Number.isSafeInteger(input) && input >= 0 && input <= RemoteLimits.maxLatencyDurationMs
  if (value.kind === "long-task") return Object.keys(value).every((key) => key === "kind" || key === "at" || key === "durationMs") &&
    duration(value.durationMs) && typeof value.durationMs === "number" && value.durationMs >= 50
  if (value.kind === "client") return Object.keys(value).every((key) => key === "kind" || key === "at" || key === "surface" || key === "metric" || key === "durationMs") &&
    value.surface === "web" && ["prompt.admit", "stream.delay", "transcript.load"].includes(value.metric as string) && duration(value.durationMs)
  if (value.kind !== "request" || typeof value.operation !== "string" || !isOperation(value.operation)) return false
  telemetryRequestOperations ??= new Set(Object.values(enumLabels[Telemetry_RequestSample_operationSchema.typeName] ?? {}))
  if (!telemetryRequestOperations.has(value.operation) ||
    value.operation === "machine.latency.append" || value.operation === "machine.latency.list" ||
    value.operation === "machine.telemetry.consent.get" || value.operation === "machine.telemetry.consent.set" ||
    (typeof value.outcome !== "string" || !["ok", "failed", "unknown", "unavailable"].includes(value.outcome)) ||
    !duration(value.queueMs) || !duration(value.totalMs) ||
    (value.settlementMs !== undefined && !duration(value.settlementMs)) ||
    Object.keys(value).some((key) => !["kind", "at", "operation", "outcome", "reason", "queueMs", "settlementMs", "totalMs"].includes(key))) return false
  if (value.outcome === "unavailable") {
    if (value.reason !== undefined && (typeof value.reason !== "string" || !["not-connected", "in-flight-limit", "request-limit", "cancelled"].includes(value.reason))) return false
  } else if (value.reason !== undefined) return false
  return typeof value.queueMs === "number" && typeof value.totalMs === "number" &&
    (value.settlementMs === undefined ? value.queueMs === value.totalMs :
      typeof value.settlementMs === "number" && value.queueMs + value.settlementMs === value.totalMs)
}

function predictionMemory(value: unknown) {
  return Array.isArray(value) && value.length <= 2 && new Set(value).size === value.length &&
    value.every((item) => item === "repository" || item === "knowledge")
}

function validWorkspace(value: unknown): boolean {
  return typeof value === "string" && value.length > 0 && value.length <= 128
}

function validName(value: unknown): boolean {
  return typeof value === "string" && value.length > 0 && value.length <= 128
}

function validModel(value: unknown): boolean {
  return isRecord(value) && validName(value.providerID) && validName(value.id) &&
    (value.variant === undefined || validName(value.variant)) &&
    (value.profile === undefined || validName(value.profile)) &&
    Object.keys(value).every((key) => key === "providerID" || key === "id" || key === "variant" || key === "profile")
}

function parseResponse(frame: Record<string, unknown>): ParseResult<RemoteResponse> {
  const id = requireID(frame.id)
  if (!id.ok) return id
  if (frame.ok === true) {
    const keys = withOnlyKeys(frame, ["type", "id", "ok", "value", "chunk"], frame.type)
    if (!keys.ok) return keys
    if (!("value" in frame)) return invalid()
    const chunk = parseChunk(frame.chunk)
    if (!chunk.ok) return chunk
    return {
      ok: true,
      value:
        chunk.value === undefined
          ? { type: "response", id: id.value, ok: true, value: frame.value }
          : { type: "response", id: id.value, ok: true, value: frame.value, chunk: chunk.value },
    }
  }
  if (frame.ok !== false) return invalid()
  const keys = withOnlyKeys(frame, ["type", "id", "ok", "error"], frame.type)
  if (!keys.ok) return keys
  const error = parseError(frame.error)
  if (!error.ok) return error
  return { ok: true, value: { type: "response", id: id.value, ok: false, error: error.value } }
}

function parseChunk(value: unknown): ParseResult<RemoteResponseChunk | undefined> {
  if (value === undefined) return { ok: true, value: undefined }
  if (!isRecord(value)) return invalid()
  const keys = withOnlyKeys(value, ["index", "last"], value)
  if (!keys.ok) return keys
  const index = value.index
  if (typeof index !== "number" || !Number.isInteger(index) || index < 0 || index >= RemoteLimits.maxChunksPerResponse)
    return invalid()
  if (typeof value.last !== "boolean") return invalid()
  return { ok: true, value: { index, last: value.last } }
}

/** Reassembles chunked response slices. Rejects a truncated or malformed sequence. */
export function parseChunkedValue(parts: readonly string[]): ParseResult<unknown> {
  if (parts.length === 0) return invalid()
  try {
    return { ok: true, value: JSON.parse(parts.join("")) }
  } catch {
    return invalid()
  }
}

function parseEvent(frame: Record<string, unknown>): ParseResult<RemoteEvent> {
  const keys = withOnlyKeys(frame, ["type", "sessionID", "event"], frame.type)
  if (!keys.ok) return keys
  if (!isSessionID(frame.sessionID)) return invalid()
  if (!("event" in frame)) return invalid()
  return { ok: true, value: { type: "event", sessionID: frame.sessionID, event: frame.event } }
}

function parseEventBatch(frame: Record<string, unknown>): ParseResult<RemoteEventBatch> {
  const keys = withOnlyKeys(frame, ["type", "sessionID", "events"], frame.type)
  if (!keys.ok) return keys
  if (!isSessionID(frame.sessionID)) return invalid()
  if (!Array.isArray(frame.events) || frame.events.length === 0 || frame.events.length > RemoteLimits.maxEventBatch) return invalid()
  return { ok: true, value: { type: "events", sessionID: frame.sessionID, events: frame.events } }
}

function parseSessions(frame: Record<string, unknown>): ParseResult<RemoteSessions> {
  return withOnlyKeys(frame, ["type"], { type: "sessions" })
}

function parseStatus(frame: Record<string, unknown>): ParseResult<RemoteStatus> {
  const keys = withOnlyKeys(frame, ["type", "running", "attention", "outstanding", "failed", "lost", "details"], frame.type)
  if (!keys.ok) return keys
  if (!Array.isArray(frame.running) || !Array.isArray(frame.attention) ||
    frame.running.length > RemoteLimits.maxStatusSessions || frame.attention.length > RemoteLimits.maxStatusSessions ||
    !frame.running.every(isSessionID) || !frame.attention.every(isSessionID) ||
    new Set(frame.running).size !== frame.running.length || new Set(frame.attention).size !== frame.attention.length ||
    (frame.outstanding !== undefined && (!Array.isArray(frame.outstanding) || frame.outstanding.length > RemoteLimits.maxStatusSessions ||
      !frame.outstanding.every(isSessionID) || new Set(frame.outstanding).size !== frame.outstanding.length))) return invalid()
  const attention = frame.attention
  if (frame.failed !== undefined && (!Array.isArray(frame.failed) || frame.failed.length > RemoteLimits.maxStatusSessions ||
    !frame.failed.every(isSessionID) || new Set(frame.failed).size !== frame.failed.length ||
    !frame.failed.every((id) => attention.includes(id)))) return invalid()
  if (frame.lost !== undefined && (!Array.isArray(frame.lost) || frame.lost.length > RemoteLimits.maxStatusSessions ||
    !frame.lost.every(isSessionID) || new Set(frame.lost).size !== frame.lost.length ||
    !frame.lost.every((id) => attention.includes(id) && !(Array.isArray(frame.failed) && frame.failed.includes(id))))) return invalid()
  const details = frame.details === undefined ? undefined : parseAttentionDetails(frame.details, attention)
  if (details === null) return invalid()
  return { ok: true, value: { type: "status", running: frame.running, attention: frame.attention,
    ...(frame.outstanding === undefined ? {} : { outstanding: frame.outstanding }),
    ...(frame.failed === undefined ? {} : { failed: frame.failed }),
    ...(frame.lost === undefined ? {} : { lost: frame.lost }),
    ...(details === undefined ? {} : { details }) } }
}

function parseAttentionDetails(value: unknown, attention: readonly string[]): readonly RemoteAttentionDetail[] | null {
  if (!Array.isArray(value) || value.length > attention.length) return null
  const details: RemoteAttentionDetail[] = []
  for (const item of value) {
    if (!isRecord(item) || !withOnlyKeys(item, ["sessionID", "title", "need", "coordinatorSessionIDs", "audience"], item).ok) return null
    const sessionID = item.sessionID
    const title = isAlertTitle(item.title) ? item.title : undefined
    const need = isAttentionNeed(item.need) ? item.need : undefined
    const coordinatorSessionIDs = parseCoordinatorSessionIDs(item.coordinatorSessionIDs)
    if (!isSessionID(sessionID) || !attention.includes(sessionID) || details.some((detail) => detail.sessionID === sessionID) ||
      (item.title !== undefined && title === undefined) || (item.need !== undefined && need === undefined) || coordinatorSessionIDs === null) return null
    details.push({ sessionID, ...(title === undefined ? {} : { title }), ...(need === undefined ? {} : { need }),
      ...(coordinatorSessionIDs === undefined ? {} : { coordinatorSessionIDs }), ...noticeAudience(item.audience) })
  }
  return details
}

function parseAlertDetail(value: unknown): RemoteAlertDetail | undefined {
  if (!isRecord(value) || !withOnlyKeys(value, ["title", "need", "repeat", "coordinatorSessionIDs"], value).ok) return undefined
  const title = isAlertTitle(value.title) ? value.title : undefined
  const need = value.need === "failed" || value.need === "blocked" || value.need === "lost" || isAttentionNeed(value.need) ? value.need : undefined
  const coordinatorSessionIDs = parseCoordinatorSessionIDs(value.coordinatorSessionIDs)
  if ((value.title !== undefined && title === undefined) || (value.need !== undefined && need === undefined) || (value.repeat !== undefined && value.repeat !== true) || coordinatorSessionIDs === null) return undefined
  return alertDetailWire({ title, need, ...(value.repeat === true ? { repeat: true } : {}), ...(coordinatorSessionIDs === undefined ? {} : { coordinatorSessionIDs }) })
}

function alertDetailWire(detail: RemoteAlertDetail): RemoteAlertDetail {
  return { ...(detail.title === undefined ? {} : { title: detail.title }), ...(detail.need === undefined ? {} : { need: detail.need }),
    ...(detail.repeat === true ? { repeat: true } : {}),
    ...(detail.coordinatorSessionIDs === undefined ? {} : { coordinatorSessionIDs: [...detail.coordinatorSessionIDs] }) }
}

function isAttentionNeed(value: unknown): value is RemoteAttentionNeed {
  return value === "permission" || value === "question" || value === "review"
}

export function isAlertTitle(value: unknown): value is string {
  return boundedTitle(value, RemoteLimits.maxAlertTitleChars)
}

export function isSessionTitle(value: unknown): value is string {
  return boundedTitle(value, RemoteLimits.maxSessionTitleChars)
}

function boundedTitle(value: unknown, maxChars: number): value is string {
  return typeof value === "string" && value.trim() === value && value.length > 0 &&
    Array.from(value).length <= maxChars && !/[\u0000-\u001f\u007f-\u009f\u202a-\u202e\u2066-\u2069]/.test(value)
}

export function alertTitle(value: string): string | undefined {
  const clean = value.replace(/[\u0000-\u001f\u007f-\u009f\u202a-\u202e\u2066-\u2069]/g, " ").replace(/\s+/g, " ").trim()
  const points = Array.from(clean)
  const bounded = points.length <= RemoteLimits.maxAlertTitleChars ? clean : `${points.slice(0, RemoteLimits.maxAlertTitleChars - 1).join("").trimEnd()}…`
  return bounded.length === 0 ? undefined : bounded
}

const noticeIDPattern = /^ntc_[1-9][0-9]{0,14}$/

function noticeWire(notice: RemoteNotice) {
  return { id: notice.id, category: notice.category, sessionID: notice.sessionID, createdAt: notice.createdAt }
}

function isCount(value: unknown): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0
}

const quotaFields = ["providerID", "windowID", "milestone", "resetAt"] as const

function parseQuota(frame: Record<string, unknown>): RemoteQuota | undefined {
  if (!isAlertTitle(frame.providerID) || Array.from(frame.providerID).length > 64 ||
    !isAlertTitle(frame.windowID) || Array.from(frame.windowID).length > 64 ||
    !isCount(frame.resetAt) || frame.resetAt === 0 ||
    frame.milestone !== "almost-out" && frame.milestone !== "cutting-it-close" && frame.milestone !== "will-run-out") return undefined
  return { providerID: frame.providerID, windowID: frame.windowID, milestone: frame.milestone, resetAt: frame.resetAt }
}

function parseNoticeRequest(frame: Record<string, unknown>): ParseResult<RemoteNoticeRequest> {
  const id = requireID(frame.id)
  if (!id.ok) return id
  const failRequest = { ok: false, error: { code: "invalid_message", message: "Input does not match the remote operation" }, id: id.value } as const
  const keys = withOnlyKeys(frame, ["type", "id", "operation", "input"], frame.type)
  if (!keys.ok) return keys
  const operation = frame.operation as RemoteNoticeOperation
  if (operation === "notice.subscribe" || operation === "notice.readAll")
    return frame.input === undefined ? { ok: true, value: { type: "request", id: id.value, operation } } : failRequest
  if (!isRecord(frame.input)) return failRequest
  if (operation === "notice.list") {
    if (Object.keys(frame.input).some((key) => key !== "before") || typeof frame.input.before !== "string" || noticeSequence(frame.input.before) === undefined) return failRequest
    return { ok: true, value: { type: "request", id: id.value, operation, input: { before: frame.input.before } } }
  }
  if (Object.keys(frame.input).some((key) => key !== "ids")) return failRequest
  const ids = parseNoticeIDs(frame.input.ids)
  return ids.ok ? { ok: true, value: { type: "request", id: id.value, operation, input: { ids: ids.value } } } : failRequest
}

function parseNoticeFrame(frame: Record<string, unknown>): ParseResult<RemoteNoticeFrame> {
  if (frame.type === "notice.quota") {
    const keys = withOnlyKeys(frame, ["type", ...quotaFields, "at"], frame)
    const quota = parseQuota(frame)
    return keys.ok && quota && isCount(frame.at) && frame.at > 0
      ? { ok: true, value: { type: "notice.quota", ...quota, at: frame.at } }
      : invalid()
  }
  if (frame.type === "notice.cleared" || frame.type === "notice.unavailable") {
    const keys = withOnlyKeys(frame, ["type"], frame.type)
    return keys.ok ? { ok: true, value: { type: frame.type } } : keys
  }
  if (frame.type === "notice.offline") {
    const keys = withOnlyKeys(frame, ["type", "at"], frame.type)
    return keys.ok && isCount(frame.at) && frame.at > 0 ? { ok: true, value: { type: "notice.offline", at: frame.at } } : invalid()
  }
  if (frame.type === "notice.present") {
    const keys = withOnlyKeys(frame, ["type", "items"], frame.type)
    if (!keys.ok) return keys
    return parsePresentations(frame.items)
  }
  if (frame.type === "notice.removed") {
    const keys = withOnlyKeys(frame, ["type", "ids", "total"], frame.type)
    if (!keys.ok) return keys
    const ids = parseNoticeIDs(frame.ids)
    return ids.ok && isCount(frame.total) ? { ok: true, value: { type: "notice.removed", ids: ids.value, total: frame.total } } : invalid()
  }
  if (frame.type !== "notice.added") return invalid()
  const keys = withOnlyKeys(frame, ["type", "notices", "total"], frame.type)
  if (!keys.ok) return keys
  if (!Array.isArray(frame.notices) || frame.notices.length === 0 || frame.notices.length > RemoteLimits.maxNoticeBatch || !isCount(frame.total)) return invalid()
  const notices = parseNotices(frame.notices)
  return notices.ok ? { ok: true, value: { type: "notice.added", notices: notices.value, total: frame.total } } : notices
}

function parsePresentations(values: unknown): ParseResult<RemoteNoticeFrame> {
  if (!Array.isArray(values) || values.length === 0 || values.length > RemoteLimits.maxNoticeBatch) return invalid()
  const items: RemoteNoticePresentation[] = []
  for (const value of values) {
    if (!isRecord(value)) return invalid()
    if (value.kind === "quota") {
      const quota = parseQuota(value)
      if (!quota || !withOnlyKeys(value, ["kind", ...quotaFields], value).ok ||
        items.some((item) => item.kind === "quota" && quotaKey(item) === quotaKey(quota))) return invalid()
      items.push({ kind: "quota", ...quota })
      continue
    }
    if (value.kind === "offline") {
      const at = value.at
      if (!withOnlyKeys(value, ["kind", "at"], value).ok || !isCount(at) || at <= 0 || items.some((item) => item.kind === "offline" && item.at === at)) return invalid()
      items.push({ kind: "offline", at })
      continue
    }
    if (value.kind !== "notice" || !withOnlyKeys(value, ["kind", "notice", "detail"], value).ok) return invalid()
    const notice = parseNotice(value.notice)
    const detail = value.detail === undefined ? undefined : parseAlertDetail(value.detail)
    if (!notice.ok || (value.detail !== undefined && detail === undefined) ||
      items.some((item) => item.kind === "notice" && item.notice.id === notice.value.id)) return invalid()
    items.push({ kind: "notice", notice: notice.value, ...(detail === undefined ? {} : { detail }) })
  }
  return { ok: true, value: { type: "notice.present", items } }
}

function parseNotices(values: readonly unknown[]): ParseResult<readonly RemoteNotice[]> {
  const notices: RemoteNotice[] = []
  for (const value of values) {
    const notice = parseNotice(value)
    if (!notice.ok || notices.some((entry) => entry.id === notice.value.id)) return invalid()
    notices.push(notice.value)
  }
  return { ok: true, value: notices }
}

function parseNotice(value: unknown): ParseResult<RemoteNotice> {
  if (!isRecord(value) || Object.keys(value).some((key) => key !== "id" && key !== "category" && key !== "sessionID" && key !== "createdAt")) return invalid()
  if (typeof value.id !== "string" || noticeSequence(value.id) === undefined) return invalid()
  if ((value.category !== "approval-requested" && value.category !== "agent-completed") || !isSessionID(value.sessionID) || !isCount(value.createdAt)) return invalid()
  return { ok: true, value: { id: value.id, category: value.category, sessionID: value.sessionID, createdAt: value.createdAt } }
}

function parseNoticeIDs(value: unknown): ParseResult<readonly string[]> {
  if (!Array.isArray(value) || value.length === 0 || value.length > RemoteLimits.maxNoticeBatch) return invalid()
  const ids: string[] = []
  for (const entry of value) {
    if (typeof entry !== "string" || noticeSequence(entry) === undefined || ids.includes(entry)) return invalid()
    ids.push(entry)
  }
  return { ok: true, value: ids }
}

function parseSubscriptions(frame: Record<string, unknown>): ParseResult<RemoteSubscriptions> {
  const keys = withOnlyKeys(frame, ["type", "clientID", "sessionIDs"], frame.type)
  if (!keys.ok) return keys
  if (!isClientID(frame.clientID)) return invalid()
  if (!Array.isArray(frame.sessionIDs) || frame.sessionIDs.length > RemoteLimits.maxSubscriptionsPerClient) return invalid()
  const sessionIDs: string[] = []
  for (const value of frame.sessionIDs) {
    if (!isSessionID(value)) return invalid()
    if (!sessionIDs.includes(value)) sessionIDs.push(value)
  }
  return { ok: true, value: { type: "subscriptions", clientID: frame.clientID, sessionIDs } }
}

function isClientID(value: unknown): value is string {
  return typeof value === "string" && value.length > 0 && value.length <= 64 && /^[A-Za-z0-9_-]+$/.test(value)
}

function isPriorityMode(value: unknown): value is RemotePriorityMode {
  return value === "interactive" || value === "background"
}

function parseError(value: unknown): ParseResult<RemoteError> {
  if (!isRecord(value)) return invalid()
  const keys = withOnlyKeys(value, ["code", "message"], value)
  if (!keys.ok) return keys
  const code = value.code
  if (typeof code !== "string" || code.length === 0 || code.length > RemoteLimits.maxErrorCodeChars) return invalid()
  if (!isErrorCode(code)) return invalid()
  if (typeof value.message !== "string") return invalid()
  if (value.message.length > RemoteLimits.maxErrorMessageChars) return invalid()
  return { ok: true, value: { code, message: value.message } }
}

function decodeJson(raw: string): ParseResult<unknown> {
  try {
    return { ok: true, value: JSON.parse(raw) }
  } catch {
    return fail("invalid_message", "Message is not valid JSON")
  }
}

function withOnlyKeys<Value>(
  frame: Record<string, unknown>,
  allowed: readonly string[],
  value: Value,
): ParseResult<Value> {
  if (Object.keys(frame).some((key) => !allowed.includes(key))) return invalid()
  return { ok: true, value }
}

function requireID(value: unknown): ParseResult<string> {
  if (typeof value !== "string" || value.length === 0 || value.length > RemoteLimits.maxRequestIDChars) return invalid()
  if (!/^[A-Za-z0-9_-]+$/.test(value)) return invalid()
  return { ok: true, value }
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function isOperation(value: string): value is RemoteOperation {
  return (remoteOperations as readonly string[]).includes(value)
}

export function isRemoteOperation(value: string): value is RemoteOperation {
  return isOperation(value)
}

export function isRemoteSessionOperation(value: string): value is (typeof remoteSessionOperations)[number] {
  return (remoteSessionOperations as readonly string[]).includes(value)
}

export function validRemoteInput(operation: RemoteOperation, input: unknown): boolean {
  return validOperationInput(operation, input)
}

/** Session IDs are `packages/schema` session identifiers; reject anything else before forwarding. */
export function isSessionID(value: unknown): value is string {
  return (
    typeof value === "string" &&
    value.length > 0 &&
    value.length <= RemoteLimits.maxSessionIDChars &&
    /^ses[A-Za-z0-9_-]+$/.test(value)
  )
}

export function isInteractionGeneration(value: unknown): value is string {
  return typeof value === "string" && /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(value)
}

const remoteErrorCodeSet: ReadonlySet<string> = new Set(remoteErrorCodes)

function isErrorCode(value: string): value is RemoteErrorCode {
  return remoteErrorCodeSet.has(value)
}

function invalid(): { readonly ok: false; readonly error: RemoteError } {
  return fail("invalid_message", "Message does not match the remote envelope")
}

function fail(code: RemoteErrorCode, message: string): { readonly ok: false; readonly error: RemoteError } {
  return { ok: false, error: { code, message } }
}

/* -------------------------------------------------------------------------- */
/* Device authentication HTTP contract                                        */
/* -------------------------------------------------------------------------- */

/** Enrollment codes are shown once, in `XXXX-XXXX-XXXX-XXXX-XXXX` groups. */
export const enrollmentCodePattern = /^[A-Z0-9]{4}(-[A-Z0-9]{4}){4}$/

export const enrollmentCodeChars = 20

/** A P-256 public key in JWK form. Private keys never leave the device. */
export type RemotePublicKey = {
  readonly kty: "EC"
  readonly crv: "P-256"
  readonly x: string
  readonly y: string
}

export type RemoteDeviceInfo = {
  readonly id: string
  readonly name: string
  readonly alias?: string | null
  readonly createdAt: number
  readonly lastSeenAt?: number
  readonly revokedAt?: number
  readonly status: "active" | "revoked"
  /** Current authenticated local-agent presence, read from the device relay. */
  readonly online: boolean
}

export type MeResponse = {
  readonly user: { readonly id: string }
  readonly session: { readonly expiresAt: number }
  readonly devices: readonly RemoteDeviceInfo[]
}

/** `GET /api/devices` body. */
export type DevicesResponse = { readonly devices: readonly RemoteDeviceInfo[] }

export const deviceAliasLimit = 48
export type DeviceAliasRequest = { readonly alias: string | null }
export type DeviceAliasResponse = { readonly deviceID: string; readonly alias: string | null }

export function parseDeviceAliasRequest(value: unknown): ParseResult<DeviceAliasRequest> {
  if (!isRecord(value) || !withOnlyKeys(value, ["alias"], value).ok) return invalidBody()
  if (value.alias === null) return { ok: true, value: { alias: null } }
  if (typeof value.alias !== "string" || /[\x00-\x1f\x7f\u0085\u2028\u2029]/.test(value.alias)) return invalidBody()
  const alias = value.alias.trim()
  return alias.length > 0 && alias.length <= deviceAliasLimit ? { ok: true, value: { alias } } : invalidBody()
}

export type CreateEnrollmentResponse = {
  readonly enrollmentID: string
  readonly code: string
  readonly expiresAt: number
}

export type PendingEnrollment = {
  readonly enrollmentID: string
  readonly createdAt: number
  readonly expiresAt: number
}

export type PendingEnrollmentsResponse = {
  readonly enrollments: readonly PendingEnrollment[]
}

export type EnrollRequest = {
  readonly enrollmentID: string
  readonly code: string
  readonly name: string
  readonly publicKey: RemotePublicKey
}

export type EnrollResponse = { readonly deviceID: string }

export type ChallengeRequest = { readonly deviceID: string }

export type ChallengeResponse = {
  readonly challengeID: string
  readonly nonce: string
  readonly expiresAt: number
}

export type DeviceTokenRequest = {
  readonly deviceID: string
  readonly challengeID: string
  readonly signature: string
}

export type DeviceRefreshRequest = { readonly deviceID: string; readonly refreshToken: string }

export type DeviceTokenResponse = {
  readonly accessToken: string
  readonly accessExpiresAt: number
  readonly refreshToken: string
  readonly refreshExpiresAt: number
}

export type ApiErrorResponse = { readonly error: RemoteError }

export const pushCategories = ["agent-completed", "approval-requested", "machine-offline", "quota-pace"] as const
export type PushCategory = (typeof pushCategories)[number]
export type PushCategories = { readonly [Category in PushCategory]: boolean }
export type PushKeys = { readonly p256dh: string; readonly auth: string }
export const coordinationPushCategories = ["question", "permission", "review", "failure", "completion"] as const
export type CoordinationPushCategory = (typeof coordinationPushCategories)[number]
export type CoordinationPushFilter = { readonly scope: "all" | "coordinators" | "selected"; readonly sessionIDs?: readonly string[]; readonly categories?: readonly CoordinationPushCategory[] }
export type PushProjectFilter = { readonly sessionIDs: readonly string[]; readonly allowedSessionIDs: readonly string[]; readonly categories?: readonly CoordinationPushCategory[] }
export type PushRegistration = { readonly endpoint: string; readonly keys: PushKeys; readonly categories: PushCategories; readonly coordinationFilter?: CoordinationPushFilter; readonly projectFilters?: readonly PushProjectFilter[] }
export type PushRenewal = { readonly endpoint: string; readonly keys: PushKeys; readonly replaces: string }
export type PushSubscriptionInput = PushRegistration | PushRenewal

export type PushEndpointInput = { readonly endpoint: string }

export type PushKeyResponse = { readonly publicKey: string; readonly projectFilters?: true }

export type PushTestOutcome = "accepted" | "rejected" | "expired" | "unreachable"
export type PushTestResponse = { readonly outcome: PushTestOutcome; readonly status?: number }

export type RemoteUsageTokens = { readonly input: number; readonly output: number; readonly reasoning: number;
  readonly cache: { readonly read: number; readonly write: number } }
export type RemoteUsageProvider = { readonly providerID: string; readonly label: string; readonly profile?: string;
  readonly status: "available" | "stale" | "unsupported" | "unauthorized" | "error";
  readonly source: "provider_api" | "local_client_rpc" | "response_headers" | "response_stream" | "provider_internal_api" | "local_session";
  readonly stability: "stable" | "client_contract" | "observed" | "best_effort"; readonly updatedAt: number;
  readonly windows: readonly { readonly id: string; readonly label: string; readonly group?: string; readonly unit: "percent" | "usd" | "requests" | "tokens" | "count";
    readonly used?: number; readonly limit?: number; readonly remaining?: number; readonly unlimited?: boolean;
    readonly resetAt?: number; readonly periodSeconds?: number }[]; readonly message?: string }
export type RemoteUsageProvidersValue = { readonly data: readonly RemoteUsageProvider[] }
export type RemoteUsageMetrics = { readonly logical: number; readonly physical: number; readonly helpers: number;
  readonly continued: number; readonly fallback: number; readonly tokens: RemoteUsageTokens;
  readonly cost?: number; readonly costProvenance?: "recorded" | "current_catalog"; readonly cacheReadReported?: boolean; readonly cacheWriteReported?: boolean; readonly cacheReportedInput?: number;
  readonly usageReportedRequests?: number;
  readonly costCoverage?: RemoteUsageCostCoverage;
  readonly outcomes?: { readonly completed: number; readonly failed: number; readonly cancelled: number } }
export type RemoteUsageCostCoverage = { readonly pricedRequests: number; readonly unpricedRequests: number }
export type RemoteUsageScope = "session" | "family" | "subtree" | "backend"
export type RemoteUsageSummaryValue = { readonly data: RemoteUsageMetrics & {
  readonly scope?: RemoteUsageScope;
  readonly models?: readonly { readonly model: { readonly providerID: string; readonly id: string; readonly variant?: string; readonly profile?: string };
    readonly requests: number; readonly tokens: RemoteUsageTokens; readonly cacheReadReported?: boolean; readonly cacheWriteReported?: boolean; readonly cacheReportedInput?: number;
    readonly cost?: number; readonly costProvenance?: "recorded" | "current_catalog" }[];
  readonly latestInvalidation?: string; readonly latestNamespace?: string;
  readonly latestTiming?: { readonly promptEvalDurationNs?: number; readonly generationDurationNs?: number; readonly loadDurationNs?: number } } }
export type RemoteUsageGroup = "model" | "hour" | "day" | "month" | "session" | "project" | "agent" |
  "provider" | "provider-profile-model" | "provider-model" | "model-id" | "profile" | "prompt" | "task" | "source"
export type RemoteUsageReportInput = { readonly group: RemoteUsageGroup; readonly timeZone?: string; readonly from?: number; readonly to?: number;
  readonly providerID?: string; readonly profile?: string; readonly modelID?: string; readonly selectedEffort?: string;
  readonly offset?: number; readonly limit?: number;
  readonly sort?: "key" | "tokens" | "cost" | "steps" | "input" | "output" | "reasoning" | "cacheRead" | "cacheWrite";
  readonly order?: "asc" | "desc" }
export type RemoteUsageAnchor = { readonly sessionID: string; readonly inputID: string }
export type RemoteUsageDimensions =
  | { readonly group: "provider"; readonly providerID: string }
  | { readonly group: "provider-profile-model"; readonly providerID: string; readonly profile?: string; readonly profileState: "recorded" | "provider-default"; readonly modelID: string }
  | { readonly group: "provider-model"; readonly providerID: string; readonly modelID: string }
  | { readonly group: "model-id"; readonly modelID: string }
  | { readonly group: "profile"; readonly providerID: string; readonly profile?: string; readonly profileState: "recorded" | "provider-default" }
  | { readonly group: "prompt"; readonly anchor?: RemoteUsageAnchor; readonly attribution: "complete" | "partial" | "unattributed" }
  | { readonly group: "task"; readonly sessionID?: string; readonly attribution: "complete" | "partial" | "unattributed" }
export type RemoteUsageSpeed = { readonly firstOutputP50Ms?: number; readonly firstOutputP95Ms?: number; readonly firstOutputP99Ms?: number;
      readonly totalP50Ms?: number; readonly totalP95Ms?: number; readonly totalP99Ms?: number; readonly outputTokensPerSecond?: number; readonly samples: number;
      readonly generationSamples: number; readonly generationP50TokensPerSecond?: number; readonly generationP90TokensPerSecond?: number;
      readonly generationP95TokensPerSecond?: number; readonly meanTokensPerSecond?: number;
      readonly providerTimedSamples: number; readonly observedSamples: number }
export type RemoteUsageReportValue = { readonly data: { readonly group: RemoteUsageGroup;
  readonly rows: readonly (RemoteUsageMetrics & { readonly key: string; readonly label: string;
    readonly model?: { readonly providerID: string; readonly id: string; readonly variant?: string; readonly profile?: string };
    readonly dimensions?: RemoteUsageDimensions;
    readonly concurrency?: number;
    readonly duration?: { readonly milliseconds: number; readonly running: boolean; readonly resumed: boolean };
    readonly owner?: { readonly sessionID: string; readonly title?: string };
    readonly speed?: RemoteUsageSpeed })[];
  readonly total: RemoteUsageMetrics; readonly rowCount: number; readonly nextOffset?: number; readonly speed?: RemoteUsageSpeed;
  readonly scope?: RemoteUsageScope } }

export type RemoteUsageCost = RemoteUsageCostCoverage & { readonly total?: number; readonly partialRequests?: number; readonly known?: number; readonly provenance?: "recorded" | "current_catalog" }
export type RemoteUsageBreakdown = { readonly requests: number; readonly tokens: RemoteUsageTokens; readonly cost: RemoteUsageCost }
export type RemoteUsageHelper = RemoteUsageBreakdown & { readonly source: "step" | "title" | "goal" | "compaction" | "decision" | "prediction" | "prompt" | "harness-probe" | "harness-propose" | "harness-compose" | "harness-reflect" }
export type RemoteUsagePromptInput = { readonly inputIDs: readonly string[] }
export type RemoteUsageTaskInput = { readonly sessionIDs: readonly string[] }
export type RemoteUsagePromptCost = { readonly anchor: RemoteUsageAnchor; readonly status: "settled" | "so-far";
  readonly attribution: "complete" | "partial" | "unattributed"; readonly history: "retained" | "partial";
  readonly total: RemoteUsageBreakdown; readonly main: RemoteUsageBreakdown; readonly children: RemoteUsageBreakdown; readonly helpers: readonly RemoteUsageHelper[] }
export type RemoteUsagePromptCostsValue = { readonly data: { readonly units: readonly RemoteUsagePromptCost[]; readonly unattributed: RemoteUsageBreakdown; readonly history: "retained" | "partial" } }
export type RemoteUsageTaskCost = { readonly sessionID: string; readonly usageAnchor?: RemoteUsageAnchor; readonly status: "settled" | "so-far";
  readonly attribution: "complete" | "partial" | "unattributed"; readonly history: "retained" | "partial";
  readonly total: RemoteUsageBreakdown; readonly main: RemoteUsageBreakdown; readonly children: RemoteUsageBreakdown; readonly helpers: readonly RemoteUsageHelper[] }
export type RemoteUsageTaskCostsValue = { readonly data: { readonly tasks: readonly RemoteUsageTaskCost[]; readonly total: RemoteUsageBreakdown; readonly history: "retained" | "partial" } }
export type RemoteUsageForecastInput = { readonly localScope: "backend" | "location" }
export type RemoteQuotaPace = { readonly verdict: "ahead" | "cutting-it-close" | "will-run-out"; readonly projectedUsedAtReset: number; readonly exhaustionAt?: number }
export type RemoteUsageForecast = { readonly asOf: number; readonly localScope: "backend" | "location";
  readonly localRates?: readonly { readonly providerID: string; readonly profile?: string; readonly modelID?: string;
    readonly observedFrom: number; readonly observedTo: number; readonly tokensPerMinute: number; readonly tokensPerMinute5?: number;
    readonly tokensPerMinute60?: number; readonly estimatedUSDPerHour?: number; readonly coverage: RemoteUsageCostCoverage }[];
  readonly quotas?: readonly { readonly providerID: string; readonly profile?: string; readonly windowID: string;
    readonly unit: RemoteUsageProvider["windows"][number]["unit"]; readonly source: RemoteUsageProvider["source"]; readonly stability: RemoteUsageProvider["stability"];
    readonly updatedAt: number; readonly state: "estimated" | "insufficient" | "exhausted" | "unlimited";
    readonly method?: "quota-delta-ema" | "window-mean"; readonly evidence: "low" | "medium" | "insufficient";
    readonly reason?: string; readonly observedFrom?: number; readonly observedTo?: number; readonly ratePerHour?: number;
    readonly exhaustionAt?: number; readonly projectedUsedAtReset?: number; readonly pace?: RemoteQuotaPace }[] }
export type RemoteUsageForecastValue = { readonly data: RemoteUsageForecast }
export type RemoteUsageDashboardInput = { readonly daily?: RemoteUsageReportInput; readonly monthly?: RemoteUsageReportInput; readonly breakdown?: RemoteUsageReportInput; readonly refresh?: boolean }
export type RemoteUsageLiveModel = { readonly model: { readonly providerID: string; readonly id: string; readonly variant?: string; readonly profile?: string };
  readonly active: number; readonly streaming: number; readonly outputTokensPerSecond?: number }
export type RemoteUsageLive = { readonly asOf: number; readonly active: number; readonly streaming: number; readonly outputTokensPerSecond?: number;
  readonly models: readonly RemoteUsageLiveModel[]; readonly history: readonly { readonly at: number; readonly active: number; readonly outputTokensPerSecond?: number }[] }
export type RemoteUsageDashboardQuota =
  | { readonly status: "preparing" }
  | { readonly status: "ready"; readonly providers: readonly RemoteUsageProvider[]; readonly forecast: RemoteUsageForecast }
  | { readonly status: "error"; readonly message: string }
export type RemoteUsageDashboard =
  | { readonly status: "preparing"; readonly notice?: string }
  | { readonly status: "error"; readonly message: string }
  | { readonly status: "ready"; readonly asOf: number; readonly revision: string; readonly summary: RemoteUsageSummaryValue["data"]; readonly quota: RemoteUsageDashboardQuota; readonly live: RemoteUsageLive;
    readonly daily?: RemoteUsageReportValue["data"]; readonly monthly?: RemoteUsageReportValue["data"]; readonly breakdown?: RemoteUsageReportValue["data"]; readonly backfilling?: boolean; readonly features?: RemoteFeatureReport }
export type RemoteUsageDashboardValue = { readonly data: RemoteUsageDashboard }

export type RemoteIncidentKind = "fallback" | "guardrail-escalated" | "guardrail-rejected"
export type RemoteIncidentModelRef = { readonly id: string; readonly providerID: string; readonly variant?: string; readonly profile?: string }
export type RemoteIncidentReportInput = { readonly group: "model" | "agent"; readonly from?: number; readonly to?: number; readonly offset?: number; readonly limit?: number }
export type RemoteIncidentReportRow = { readonly providerID: string; readonly modelID: string; readonly agent?: string;
  readonly fallbacks: number; readonly escalated: number; readonly rejected: number; readonly last: number }
export type RemoteIncidentReport = { readonly data: { readonly rows: readonly RemoteIncidentReportRow[]; readonly groups: number } }
export type RemoteIncidentRecentInput = { readonly provider: string; readonly model: string; readonly agent?: string; readonly limit?: number }
export type RemoteIncidentItem = { readonly id: string; readonly time: number; readonly kind: RemoteIncidentKind; readonly category: string;
  readonly ruleIDs: readonly string[]; readonly agent: string; readonly variant?: string; readonly profile?: string;
  readonly target?: RemoteIncidentModelRef; readonly decidedBy?: "decision-model" | "client" }
export type RemoteIncidentRecent = { readonly data: { readonly items: readonly RemoteIncidentItem[] } }
export type RemoteIncidentGuidanceInput = { readonly provider: string; readonly model: string }
export type RemoteIncidentGuidance = { readonly data: { readonly text?: string; readonly clearedAt?: number; readonly enabled: boolean } }

export function parseCoordinationPushFilter(value: unknown): CoordinationPushFilter | undefined {
  if (!isRecord(value) || !withOnlyKeys(value, ["scope", "sessionIDs", "categories"], value).ok) return undefined
  if (value.scope !== "all" && value.scope !== "coordinators" && value.scope !== "selected") return undefined
  if (value.sessionIDs !== undefined && (!Array.isArray(value.sessionIDs) || value.sessionIDs.length > 128 ||
    !value.sessionIDs.every(isSessionID) || new Set(value.sessionIDs).size !== value.sessionIDs.length)) return undefined
  if (value.categories !== undefined && (!Array.isArray(value.categories) || value.categories.length > coordinationPushCategories.length ||
    !value.categories.every((category) => (coordinationPushCategories as readonly string[]).includes(category as string)) ||
    new Set(value.categories).size !== value.categories.length)) return undefined
  return { scope: value.scope,
    ...(value.sessionIDs === undefined ? {} : { sessionIDs: [...value.sessionIDs] as string[] }),
    ...(value.categories === undefined ? {} : { categories: [...value.categories] as CoordinationPushCategory[] }) }
}

export function noticeAudience(value: unknown): { readonly audience?: RemoteNoticeAudience } {
  if (!isRecord(value) || typeof value.muted !== "boolean") return {}
  const listed = value.excludedSubscriptionIds ?? []
  if (!Array.isArray(listed) || !listed.every(isPushSubscriptionID)) return {}
  return { audience: { muted: value.muted, excludedSubscriptionIds: listed } }
}

export function isPushSubscriptionID(value: unknown): value is string {
  return typeof value === "string" && /^[A-Za-z0-9_-]{22}$/.test(value)
}

export async function pushSubscriptionID(endpoint: string): Promise<string> {
  const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(endpoint)))
  return btoa(String.fromCharCode(...digest)).replaceAll("+", "-").replaceAll("/", "_").slice(0, 22)
}

export function addressedSubscriptions<T>(
  subscriptions: readonly { readonly id: string; readonly value: T }[],
  audience: RemoteNoticeAudience | undefined,
  pendingDecision: boolean,
): readonly T[] {
  const everyone = subscriptions.map((item) => item.value)
  if (audience === undefined) return everyone
  const listed = audience.muted ? [] : subscriptions.filter((item) => !audience.excludedSubscriptionIds.includes(item.id)).map((item) => item.value)
  return listed.length === 0 && pendingDecision ? everyone : listed
}

export type CoordinationPushEvent = { readonly category: string; readonly need?: string; readonly sessionID?: string; readonly coordinatorSessionIDs?: readonly string[] }

export function coordinationPushCategory(event: CoordinationPushEvent): CoordinationPushCategory | undefined {
  if (event.category === "agent-completed") return "completion"
  if (event.category !== "approval-requested") return undefined
  if (event.need === "question") return "question"
  if (event.need === "permission") return "permission"
  if (event.need === "review") return "review"
  if (event.need === "blocked") return "review"
  if (event.need === "failed" || event.need === "lost") return "failure"
  return undefined
}

export function parsePushProjectFilters(value: unknown): readonly PushProjectFilter[] | undefined {
  if (!Array.isArray(value) || value.length > 32) return undefined
  const sessions = (list: unknown): list is string[] => Array.isArray(list) && list.length <= 128 && list.every(isSessionID) && new Set(list).size === list.length
  const parsed = value.map((entry) => {
    if (!isRecord(entry) || !withOnlyKeys(entry, ["sessionIDs", "allowedSessionIDs", "categories"], entry).ok || !sessions(entry.sessionIDs) || !sessions(entry.allowedSessionIDs)) return undefined
    const categories = entry.categories === undefined ? undefined : parseCoordinationPushFilter({ scope: "all", categories: entry.categories })?.categories
    if (entry.categories !== undefined && categories === undefined) return undefined
    return { sessionIDs: [...entry.sessionIDs], allowedSessionIDs: [...entry.allowedSessionIDs], ...(categories === undefined ? {} : { categories }) }
  })
  return parsed.every((entry) => entry !== undefined) ? parsed : undefined
}

export function coordinationPushAllows(filter: CoordinationPushFilter | undefined, event: CoordinationPushEvent, projects?: readonly PushProjectFilter[]): boolean {
  if (event.sessionID === undefined) return true
  const project = projects?.find((entry) => entry.sessionIDs.includes(event.sessionID!))
  if (project) {
    const category = project.categories === undefined ? undefined : coordinationPushCategory(event)
    if (project.categories !== undefined && (category === undefined || !project.categories.includes(category))) return false
    return project.allowedSessionIDs.includes(event.sessionID)
  }
  if (filter === undefined) return true
  if (filter.categories !== undefined) {
    const category = coordinationPushCategory(event)
    if (category === undefined || !filter.categories.includes(category)) return false
  }
  if (filter.scope === "all") return true
  if (event.coordinatorSessionIDs?.includes(event.sessionID) !== true) return false
  if (filter.scope === "coordinators") return true
  return (filter.sessionIDs ?? []).includes(event.sessionID)
}

export function parsePushSubscription(value: unknown): ParseResult<PushSubscriptionInput> {
  if (!isRecord(value) || !isRecord(value.keys)) return invalidBody()
  const renewal = "replaces" in value
  if (!withOnlyKeys(value, renewal ? ["endpoint", "keys", "replaces"] : ["endpoint", "keys", "categories", "coordinationFilter", "projectFilters"], value).ok ||
    !withOnlyKeys(value.keys, ["p256dh", "auth"], value.keys).ok) return invalidBody()
  if (!isPushEndpoint(value.endpoint) || !isPushKey(value.keys.p256dh, 65, 87, 4) || !isPushKey(value.keys.auth, 16, 22)) return invalidBody()
  const keys = { p256dh: value.keys.p256dh, auth: value.keys.auth }
  if (renewal) return isPushEndpoint(value.replaces) ? { ok: true, value: { endpoint: value.endpoint, keys, replaces: value.replaces } } : invalidBody()
  const categories = value.categories
  if (!isRecord(categories) || Object.keys(categories).length !== pushCategories.length ||
    !pushCategories.every((category) => typeof categories[category] === "boolean")) return invalidBody()
  const coordinationFilter = value.coordinationFilter === undefined ? undefined : parseCoordinationPushFilter(value.coordinationFilter)
  if (value.coordinationFilter !== undefined && coordinationFilter === undefined) return invalidBody()
  const projectFilters = value.projectFilters === undefined ? undefined : parsePushProjectFilters(value.projectFilters)
  if (value.projectFilters !== undefined && projectFilters === undefined) return invalidBody()
  return { ok: true, value: { endpoint: value.endpoint, keys, categories: {
    "agent-completed": categories["agent-completed"] === true,
    "approval-requested": categories["approval-requested"] === true,
    "machine-offline": categories["machine-offline"] === true,
    "quota-pace": categories["quota-pace"] === true,
  }, ...(coordinationFilter === undefined ? {} : { coordinationFilter }), ...(projectFilters === undefined ? {} : { projectFilters }) } }
}

export function parsePushEndpoint(value: unknown): ParseResult<PushEndpointInput> {
  if (!isRecord(value) || !withOnlyKeys(value, ["endpoint"], value).ok || !isPushEndpoint(value.endpoint)) return invalidBody()
  return { ok: true, value: { endpoint: value.endpoint } }
}

export function parsePushTestResponse(value: unknown): ParseResult<PushTestResponse> {
  if (!isRecord(value) || !withOnlyKeys(value, ["outcome", "status"], value).ok) return invalid()
  if (value.outcome === "unreachable") return value.status === undefined ? { ok: true, value: { outcome: "unreachable" } } : invalid()
  if ((value.outcome !== "accepted" && value.outcome !== "rejected" && value.outcome !== "expired") ||
    typeof value.status !== "number" || !Number.isInteger(value.status) || value.status < 100 || value.status > 599) return invalid()
  return { ok: true, value: { outcome: value.outcome, status: value.status } }
}

function isPushEndpoint(value: unknown): value is string {
  if (typeof value !== "string" || value.length === 0 || value.length > 2_048) return false
  try {
    const url = new URL(value)
    if (url.protocol !== "https:" || url.username || url.password || url.port || url.hash) return false
    return url.hostname === "fcm.googleapis.com" || url.hostname === "updates.push.services.mozilla.com" ||
      url.hostname === "web.push.apple.com" || url.hostname.endsWith(".push.apple.com") ||
      url.hostname.endsWith(".notify.windows.com")
  } catch {
    return false
  }
}

function isPushKey(value: unknown, bytes: number, chars: number, first?: number): value is string {
  if (typeof value !== "string" || value.length !== chars || !isBase64Url(value)) return false
  try {
    const decoded = atob(value.replaceAll("-", "+").replaceAll("_", "/"))
    return decoded.length === bytes && (first === undefined || decoded.charCodeAt(0) === first)
  } catch {
    return false
  }
}

export const deviceNameLimit = 100

export function parseEnrollRequest(value: unknown): ParseResult<EnrollRequest> {
  if (!isRecord(value)) return invalidBody()
  const keys = withOnlyKeys(value, ["enrollmentID", "code", "name", "publicKey"], value)
  if (!keys.ok) return keys
  const enrollmentID = requireToken(value.enrollmentID, 64)
  if (!enrollmentID.ok) return enrollmentID
  if (typeof value.code !== "string" || !enrollmentCodePattern.test(value.code)) return invalidBody()
  if (typeof value.name !== "string" || value.name.trim().length === 0 || value.name.length > deviceNameLimit)
    return invalidBody()
  const publicKey = parsePublicKey(value.publicKey)
  if (!publicKey.ok) return publicKey
  return { ok: true, value: { enrollmentID: enrollmentID.value, code: value.code, name: value.name.trim(), publicKey: publicKey.value } }
}

export function parseChallengeRequest(value: unknown): ParseResult<ChallengeRequest> {
  if (!isRecord(value)) return invalidBody()
  const keys = withOnlyKeys(value, ["deviceID"], value)
  if (!keys.ok) return keys
  const deviceID = requireToken(value.deviceID, 64)
  if (!deviceID.ok) return deviceID
  return { ok: true, value: { deviceID: deviceID.value } }
}

export function parseDeviceTokenRequest(value: unknown): ParseResult<DeviceTokenRequest> {
  if (!isRecord(value)) return invalidBody()
  const keys = withOnlyKeys(value, ["deviceID", "challengeID", "signature"], value)
  if (!keys.ok) return keys
  const deviceID = requireToken(value.deviceID, 64)
  if (!deviceID.ok) return deviceID
  const challengeID = requireToken(value.challengeID, 64)
  if (!challengeID.ok) return challengeID
  if (typeof value.signature !== "string" || !isBase64Url(value.signature) || value.signature.length > 512) return invalidBody()
  return { ok: true, value: { deviceID: deviceID.value, challengeID: challengeID.value, signature: value.signature } }
}

export function parseDeviceRefreshRequest(value: unknown): ParseResult<DeviceRefreshRequest> {
  if (!isRecord(value)) return invalidBody()
  const keys = withOnlyKeys(value, ["deviceID", "refreshToken"], value)
  if (!keys.ok) return keys
  const deviceID = requireToken(value.deviceID, 64)
  if (!deviceID.ok) return deviceID
  if (typeof value.refreshToken !== "string" || !isBase64Url(value.refreshToken) || value.refreshToken.length > 256)
    return invalidBody()
  return { ok: true, value: { deviceID: deviceID.value, refreshToken: value.refreshToken } }
}

export function parsePublicKey(value: unknown): ParseResult<RemotePublicKey> {
  if (!isRecord(value)) return invalidBody()
  const keys = withOnlyKeys(value, ["kty", "crv", "x", "y"], value)
  if (!keys.ok) return keys
  if (value.kty !== "EC" || value.crv !== "P-256") return invalidBody()
  if (typeof value.x !== "string" || typeof value.y !== "string") return invalidBody()
  if (!isP256Coordinate(value.x) || !isP256Coordinate(value.y)) return invalidBody()
  return { ok: true, value: { kty: "EC", crv: "P-256", x: value.x, y: value.y } }
}

/** P-256 coordinates are 32 bytes encoded as unpadded base64url. */
function isP256Coordinate(value: string): boolean {
  return value.length === 43 && isBase64Url(value)
}

function isBase64Url(value: string): boolean {
  return value.length > 0 && /^[A-Za-z0-9_-]+$/.test(value)
}

function requireToken(value: unknown, maxChars: number): ParseResult<string> {
  if (typeof value !== "string" || value.length === 0 || value.length > maxChars) return invalidBody()
  if (!/^[A-Za-z0-9_-]+$/.test(value)) return invalidBody()
  return { ok: true, value }
}

function invalidBody(): { readonly ok: false; readonly error: RemoteError } {
  return fail("invalid_message", "Request body does not match the remote contract")
}

/** Extract a bearer token from an `Authorization` header value. */
export function parseBearerToken(value: string | null): string | undefined {
  if (value === null) return undefined
  const match = /^Bearer ([A-Za-z0-9_-]{16,256})$/.exec(value)
  return match?.[1]
}
export { RemoteAppPreview } from "./app-preview.ts"
export { previewOperation, previewRequestHeaders, maxPreviewLeases, maxPreviewOrigins, maxPreviewHeaderChars, maxRegistrationMs, leaseTagPattern, parsePreviewState, parsePreviewStateAck, parsePreviewAllocate, parsePreviewAllocateAck, parsePreviewLease, parsePreviewLeaseAck, parsePreviewRevoke, parsePreviewRequest, parsePreviewInput, parsePreviewResult, parsePreviewOrigins, sameOrigins, previewCookie, isPreviewOrigin, sha256Hex, type PreviewMethod, type PreviewState, type PreviewStateAck, type PreviewAllocate, type PreviewAllocateAck, type PreviewLease, type PreviewLeaseAck, type PreviewRevoke, type PreviewInput, type PreviewRequest, type PreviewResult } from "./preview.ts"
