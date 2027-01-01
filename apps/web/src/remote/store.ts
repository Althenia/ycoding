import { replaceEqualDeep } from "@tanstack/solid-query"
import { RemoteLimits, isRemoteLatencySample, isRemoteSessionActionAuthorized, noticeSequence, remoteSessionActionEligibilityReason, remoteSessionActionUnavailableReason, validSessionForkMessageID, validSessionRelocateWorkspaceID, validSessionRenameTitle, type CreateEnrollmentResponse, type PendingEnrollment, type RemoteDeviceInfo, type RemoteFamilyActivity, type RemoteTelemetryConsent, type RemoteTelemetryConsentState, parseNoticePage, type RemoteLatencySample, type RemoteNotice, type RemoteNoticeFrame, type RemoteNoticePage, type RemoteWorkspaceInfo } from "@ycoding-ai/remote"
import type { OperationName as RemoteOperation } from "./wire-views"
import durableVersions from "../../../shared/src/protocol/public-durable-versions.json"
import {
  MOQ_PUBLISH_DONE_GOING_AWAY,
  MOQ_PUBLISH_DONE_INTERNAL_ERROR,
  MOQ_PUBLISH_DONE_TOO_FAR_BEHIND,
  MOQ_PUBLISH_DONE_TRACK_ENDED,
  MOQ_PUBLISH_DONE_UNAUTHORIZED,
} from "../../../shared/src/protocol/v5/moq"
import { isAppView, type AppView } from "./mcp-app"
import { catalogKey, readCatalog, readFileFind, type AgentAttachmentInput, type CatalogTarget, type CatalogView, type FileAttachmentInput, type FileFindResult } from "./catalog"
import { remotePayloadCodecs, type DeviceAliasResponse } from "@ycoding-ai/remote"
import { startVoice, VoiceStartError, type VoiceOptions, type VoiceStream } from "@ycoding-ai/remote"
import { inventory, materializePage, type TranscriptPage } from "./transcript-segments"
import { boundHistory, HistoryChanges, lastEdge, measure, messagePart, messageReader, readableText, readMessagePart, reanchorHistory, shortenPage, shortenRows, storedEdges, textPart, type HistoryEdges, type HistoryWindow } from "./history-window"
import { displayDeviceName } from "./device-alias"
import { boardUpdateGroup, recordSwarmEvents, swarmLedgerKey, projectDelivery, readFilter, readProjectFilters, writeFilter, writeProjectFilter, normalizeFilter, type ExternalKind, type NotificationFilter, type ProjectFilters } from "./coordination"
import { readSessionUsageResult, readTaskCosts, type SessionUsageFailure, type SessionUsageReadResult, type SessionUsageTotal } from "./usage-read"
import { isConversationRoot } from "./session-collection"
import { restartMessage, readTeamShell, readTeamTask, type TeamShellView, type TeamTaskView } from "./team-read"
import { readGuardrailDecisions, mergeGuardrailDecisions } from "./decision-grades"
import { signInURL, type RemoteHttp, type RemoteHttpResult, type SignInProvider } from "./http"
import {
  NOTICE_WINDOW,
  createNotificationDelivery,
  notificationCategory,
  type NotificationDelivery,
  type RemoteNotificationView,
} from "./notifications"
import { chosenMachineGone, readRememberedMachine, writeRememberedMachine, type NotificationCategory } from "./preferences"
import { browserStorage, type StorageLike } from "../lib/storage"
import { purgeAnswers } from "./answer-purge"
import { videoFormat, videoRange } from "./presentation/video-results"
import {
  applySessionEvent,
  clearAssistantRetry,
  canReplyToRequest,
  guardrailContextAvailable,
  createSessionView,
  ephemeralAssistantID,
  ephemeralPartKey,
  isSessionStateNotice,
  readReviewItems,
  readSessionSkills,
  type SessionSkillsState,
  type SkillPair,
  changesReviewItems,
  modelLabel,
  readAggregateID,
  readAutonomy,
  readCompactionHistory,
  applyLogEvents,
  readCapturedChangesPage,
  readEventSequence,
  readModelRef,
  readPendingInputs,
  pendingEditRevision,
  readShellOutputPage,
  carryStreamedText,
  isCompactionRecord,
  sealedPartKeys,
  streamedPartText,
  readGuardrailRequests,
  readPermissionRequests,
  readProjectedMessage,
  readFormRequests,
  readSessionInfoList,
  readSnapshot,
  type SessionSnapshot,
  readTeamCue,
  replaceRequests,
  reconcilePendingInputs,
  shellOutputFetchFor,
  shellOutputFor,
  withShellOutputFetch,
  withShellOutputPage,
  boundContextHistory,
  withCurrentCompactions,
  type FormAnswerView,
  type OversizedMessage,
  type PendingRequestView,
  type RemoteMessageView,
  type SessionAutonomyView,
  type SessionView,
  type TeamCue,
  type ShellOutputFetch,
} from "./projection"
import { autonomyCategories, type AutonomyModes, type ExecutionMode } from "./autonomy"
import type { CompactionBrowseView, ModelRefView, ReplyRating } from "./projection"
import { applyScenarioEntry, encodeScenarioContent, newScenarioID, readScenarioAck, readScenarioList, replaceScenarios, scenarioKey, scenarioOutcome, type ScenarioAction, type ScenarioContent, type ScenarioKey, type ScenarioOutcome } from "./scenario-sync"
import { AttachmentRefused, assertRemoteRequestSize, uploadAttachments } from "./attachment-upload"
import type {
  RemoteRequestOutcome,
  RemoteTransport,
  RemoteTransportFence,
  RemoteTransportHandlers,
  RemoteTransportStatus,
} from "./transport"
import { createLatencyDiagnostics, outcomeCause } from "./latency"
import { boundPlacement, childQuestionBlocked, hasWaitingSession, heldSend, liveCauseText, relayCloseText, sessionActivityGroup, sessionListRefreshNotice, standalonePlacement, type RemoteConnectionState } from "./view-model"
import { createInteractionControl, InteractionRejected, interactionEventGeneration, readInteractionStatus, type InteractionView } from "./interaction-control"
import type { QueryClient } from "@tanstack/solid-query"
import { Store, batch } from "@tanstack/solid-store"
import { describeOutcome } from "./outcome"
import { changesProjectInbox } from "./project-continuity"
import { createRemoteQueries, createRemoteQueryClient, readWorkspaces, remoteKeys, type CoordinationOverview, type QueryScope, type RemoteLink } from "./queries"
export type TodoView = { readonly content: string; readonly status: "pending" | "in_progress" | "completed" | "cancelled"; readonly priority: "high" | "medium" | "low" }

function readTodos(value: unknown): readonly TodoView[] | undefined {
  if (!Array.isArray(value)) return undefined
  const todos = value.map((item: unknown) => {
    if (typeof item !== "object" || item === null) return undefined
    const content = Reflect.get(item, "content")
    const status = Reflect.get(item, "status")
    const priority = Reflect.get(item, "priority")
    if (typeof content !== "string" || !["pending", "in_progress", "completed", "cancelled"].includes(status) ||
      !["high", "medium", "low"].includes(priority)) return undefined
    return { content, status, priority } as TodoView
  })
  return todos.every((item) => item !== undefined) ? todos as readonly TodoView[] : undefined
}

function reuseTodos(previous: readonly TodoView[] | undefined, next: readonly TodoView[]): readonly TodoView[] {
  const items = next.map((todo, index) => {
    const old = previous?.[index]
    return old !== undefined && old.content === todo.content && old.status === todo.status && old.priority === todo.priority ? old : todo
  })
  return previous !== undefined && previous.length === items.length && items.every((todo, index) => todo === previous[index]) ? previous : items
}

function eventTodos(event: unknown, sessionID: string): readonly TodoView[] | undefined {
  if (typeof event !== "object" || event === null || Reflect.get(event, "type") !== "todo.updated") return undefined
  const data: unknown = Reflect.get(event, "data")
  if (typeof data !== "object" || data === null || Reflect.get(data, "sessionID") !== sessionID) return undefined
  return readTodos(Reflect.get(data, "todos"))
}

export type SessionInfoView = {
  readonly scope?: "bound" | "standalone"
  readonly id: string
  readonly parentID?: string
  readonly title: string
  readonly projectID?: string
  readonly directory?: string
  readonly workspaceID?: string
  readonly agent?: string
  readonly model?: ModelRefView
  readonly modelLabel?: string
  readonly updatedAt: number
  readonly activeAt?: number
  readonly archived: boolean
  readonly removed?: boolean
  readonly removedAt?: number
  readonly pinnedAt?: number
  readonly origin?: "dots-executor" | "dots-unattributed"
  /** Absent when the connection cannot report active sessions. */
  readonly running?: boolean
  readonly attention?: boolean
  readonly failed?: boolean
  readonly lost?: boolean
}

type TeamResult = { readonly status: "ok" | "failed" | "unknown"; readonly message: string; readonly shellID?: string }

type TeamView = {
  readonly rootID: string
  readonly status: "loading" | "ready" | "unsupported" | "error"
  readonly tasks: readonly TeamTaskView[]
  readonly total?: number
  readonly activeTotal?: number
  readonly economicsUnsupported?: boolean
  readonly accountingUnsupported?: boolean
  readonly economicsLoading?: boolean
  readonly next?: string
  readonly pageLoading: boolean
  readonly refreshing?: boolean
  readonly shells: readonly TeamShellView[]
  readonly shellTruncated?: boolean
  readonly shellRunningTruncated?: boolean
  readonly shellStatus: "loading" | "ready" | "unsupported" | "error"
  readonly sideChats: readonly { readonly id: string; readonly title: string; readonly updatedAt: number }[]
  readonly sideChatStatus: "loading" | "ready" | "unsupported" | "error"
  readonly sideChatNext?: string
  readonly sideChatLoading: boolean
}

function emptyTeam(rootID: string, status: TeamView["status"]): TeamView {
  return { rootID, status, tasks: [], pageLoading: false, shells: [], shellStatus: "loading", sideChats: [], sideChatStatus: "loading", sideChatLoading: false }
}

export type ReviewDecision =
  | { readonly kind: "question"; readonly answers: FormAnswerView | readonly (readonly string[])[] }
  | { readonly kind: "subagent_question"; readonly text: string }
  | { readonly kind: "guardrail" | "permission"; readonly reply: "once" | "always" | "reject" }
  | { readonly kind: "question" | "subagent_question"; readonly dismissed: true }
  | { readonly kind: "recovery"; readonly choice: "continue" | "stop" }

export type PendingMutation = {
  readonly id: string
  readonly kind: "prompt" | "command" | "compact" | "skill" | "model" | "agent" | "interrupt" | "permission" | "guardrail" | "form" | "autonomy" | "goal" | "prediction" | "promptGenerate" | "review" | "remove"
  readonly label: string
  readonly state: "sending" | "unknown" | "failed"
  readonly phase?: "preparing" | "admitting" | "evidence"
  readonly requestedModel?: ModelRefView
  readonly detail?: string
  readonly sessionID: string
  readonly operation: RemoteOperation
  readonly input: Readonly<Record<string, unknown>>
  readonly created?: number
}

/** An observed reason the selected Session is not live: the step that failed, its typed code and its message. */
export type LiveCause = { readonly stage: string; readonly code: string; readonly message: string }

/**
 * Live state of the selected Session. `verified` records that a snapshot of its history was applied in this
 * page, so its transcript can be kept and shown while live updates recover.
 */
export type SessionLive = {
  readonly sessionID: string
  readonly status: "loading" | "live" | "recovering" | "unavailable"
  readonly verified: boolean
  readonly cause?: LiveCause
}

export type MutationToast = { readonly id: string; readonly label: string; readonly state: "failed" | "unknown"; readonly detail?: string; readonly sessionID: string }

type SessionCreation = {
  readonly id: string
  readonly deviceID: string
  readonly workspace: RemoteWorkspaceInfo
  readonly status: "creating" | "unknown" | "failed"
  readonly message?: string
  readonly agent?: string
  readonly model?: ModelRefView
  readonly prompt?: { readonly text: string; readonly files?: readonly FileAttachmentInput[]; readonly agents?: readonly AgentAttachmentInput[]; readonly skills?: readonly string[] }
    | { readonly command: string; readonly arguments?: string; readonly files?: readonly FileAttachmentInput[]; readonly agents?: readonly AgentAttachmentInput[] }
}

type ForegroundRun = { readonly sessionID: string; readonly executionID: string; readonly revision: string }
export type ForegroundCheck = { readonly run?: ForegroundRun; readonly error?: string }
type SentPrompt = {
  readonly id: string
  readonly stop: boolean
  readonly woken: boolean
  readonly origin?: string
  readonly foreground?: boolean
  readonly admitted?: boolean
  readonly checking?: boolean
}

export type RemoteStoreState = {
  readonly connection: RemoteConnectionState
  readonly owner?: { readonly id: string; readonly expiresAt: number }
  readonly devices: readonly RemoteDeviceInfo[]
  readonly activeDeviceID?: string
  readonly advertised: readonly string[]
  readonly sessions: readonly SessionInfoView[]
  readonly carouselSessions?: readonly (SessionInfoView & { readonly workspaceName: string })[]
  readonly carouselStatus?: "idle" | "loading" | "ready" | "error"
  readonly sessionStatus?: { readonly running: ReadonlySet<string>; readonly attention: ReadonlySet<string>; readonly outstanding: ReadonlySet<string>; readonly failed: ReadonlySet<string>; readonly lost: ReadonlySet<string>; readonly since?: ReadonlyMap<string, number> }
  readonly catalogs: Readonly<Record<string, CatalogView>>
  readonly sessionGroups: readonly RemoteWorkspaceInfo[]
  readonly selectedWorkspaceID?: string
  readonly sessionQuery: string
  readonly sessionFilter: "all" | "waiting" | "running" | "idle"
  readonly sessionListStatus: "idle" | "loading" | "ready" | "error"
  readonly sessionListNotice?: string
  readonly sessionRowsStale?: boolean
  readonly sessionPageLoading: boolean
  readonly sessionPaginationLoading: boolean
  readonly sessionHasNext: boolean
  readonly sessionHasPrevious: boolean
  readonly selectedSessionInfo?: SessionInfoView
  /** The open Session's own usage total; `unavailable` keeps the last read total after a failed reread. Absent when unsupported. */
  readonly sessionUsage?: { readonly sessionID: string; readonly total?: SessionUsageTotal; readonly unavailable?: boolean; readonly failure?: SessionUsageFailure; readonly recovering?: true }
  readonly confirmedModelSwitches?: Readonly<Record<string, { readonly revision: number; readonly model: ModelRefView }>>
  readonly drafts: Readonly<Record<string, string>>
  /** Exact draft text that must be admitted with delivery queue. Cleared when that draft is replaced or sent. */
  readonly queuedPromptDrafts?: Readonly<Record<string, string>>
  /** Bumped when a generated prompt fills a draft so the composer can place the caret at the end. */
  readonly promptDraftFocus?: { readonly sessionID: string; readonly revision: number }
  /** Latest dismissed prediction source per composer scope. A request clears one Session so its next event can show. */
  readonly dismissedPredictions: readonly { readonly sessionID: string; readonly scope: string; readonly source: string }[]
  /** Bumps whenever the device connection is replaced or ended; read resources are keyed by device and generation. */
  readonly generation: number
  readonly inventoryRevision?: number
  readonly sessionCreation?: SessionCreation
  readonly activeSessionID?: string
  readonly closedSessionID?: string
  readonly hiddenSessionIDs?: readonly string[]
  readonly deletedSessionIDs?: readonly string[]
  readonly view?: SessionView
  readonly live?: SessionLive
  readonly interaction?: InteractionView
  readonly history?: {
    readonly status: "idle" | "loading" | "error" | "stale"
    readonly before?: string
    readonly error?: string
    /** The messages after `after` are not loaded; the newest ones follow. */
    readonly gap?: { readonly after: string; readonly failed?: true }
  }
  readonly todos?: readonly TodoView[]
  readonly team?: TeamView
  readonly familyActivity?: { readonly rootID: string; readonly status: "loading" | "ready" | "unsupported" | "error"; readonly members: readonly RemoteFamilyActivity[] }
  readonly teamCues: readonly TeamCue[]
  readonly transport: RemoteTransportStatus
  readonly latencySync: "idle" | "saving" | "saved" | "waiting" | "unsupported" | "unknown" | "failed"
  readonly notificationFilter: NotificationFilter
  readonly projectNotificationFilters?: ProjectFilters
  readonly telemetryConsent: { readonly status: "loading" | "undecided" | "enabled" | "disabled" | "unsupported" | "failed"; readonly consent?: RemoteTelemetryConsent; readonly error?: string }
  readonly lastRelayDrop?: { readonly code: number; readonly reason: string }
  readonly mutations: readonly PendingMutation[]
  readonly justSent?: Readonly<Record<string, SentPrompt>>
  readonly mutationToasts?: readonly MutationToast[]
  readonly notice?: string
  readonly noticeKind?: "recovery"
  readonly upload?: { readonly sessionID: string; readonly name: string; readonly percent: number }
  readonly uploadError?: string
  readonly notifications: readonly RemoteNotificationView[]
  readonly noticeSync: NoticeSyncState
  readonly unhandledEvents: number
}

export type NoticeSyncState = {
  readonly status: "idle" | "loading" | "ready" | "error"
  readonly total: number
  readonly loaded: number
  readonly hidden: number
  readonly loadingMore: boolean
  readonly message: string | undefined
}

export type RemoteStoreOptions = {
  readonly http: RemoteHttp
  readonly fetch?: (input: string, init?: RequestInit) => Promise<Response>
  readonly createTransport: (deviceID: string, handlers: RemoteTransportHandlers, fence: RemoteTransportFence) => RemoteTransport
  readonly schedule?: (callback: () => void, ms: number) => () => void
  /** Wake-up sources for an offline machine; default to the browser's document and window. */
  readonly document?: Pick<Document, "hidden" | "addEventListener" | "removeEventListener">
  readonly window?: Pick<Window, "addEventListener" | "removeEventListener"> & Partial<AnimationFrameProvider>
  readonly now?: () => number
  readonly monotonicNow?: () => number
  /** Holds the remembered machine; defaults to browser storage. */
  readonly storage?: StorageLike
  /** Coalesces stream deltas into one state notification. */
  readonly batchMs?: number
  readonly latencyUploadIntervalMs?: number
  readonly createMessageID?: () => string
  readonly createSessionID?: () => string
  readonly deviceName?: (deviceID: string) => string
  /** Alerts for live events; the default reads stored preferences and the browser notification API. */
  readonly notificationDelivery?: NotificationDelivery
  /** Owns the connection-scoped read resources; a private client serves stores built without one. */
  readonly queryClient?: QueryClient
}

export type SkillScope = { readonly sessionID: string; readonly generation: number; readonly deviceID: string }

export type RemoteStore = {
  readonly container: Store<RemoteStoreState>
  readonly latency: ReturnType<typeof createLatencyDiagnostics>
  readonly queryClient: QueryClient
  readonly link: RemoteLink
  readonly selectionFence: () => number
  readonly startVoice: (options: VoiceOptions) => Promise<VoiceStream>
  readonly state: () => RemoteStoreState
  readonly subscribe: (listener: () => void) => () => void
  readonly readStoredLatency: (before?: string) => Promise<
    | { readonly status: "ok"; readonly data: readonly { readonly receivedAt: number; readonly sample: RemoteLatencySample }[]; readonly next?: string }
    | { readonly status: "unavailable" | "unsupported" | "unknown" | "failed" }
  >
  readonly readTelemetryConsent: () => Promise<{ readonly status: "ok"; readonly state: RemoteTelemetryConsentState } | { readonly status: "unsupported" | "failed" | "unavailable" }>
  readonly setTelemetryConsent: (enabled: boolean) => Promise<{ readonly status: "ok"; readonly consent: RemoteTelemetryConsent } | { readonly status: "failed" | "unknown" | "unavailable" }>
  readonly signInURL: (provider: SignInProvider, redirectAfter?: string) => string
  readonly load: () => Promise<void>
  readonly logout: () => Promise<RemoteHttpResult<void>>
  readonly enrollments: () => Promise<RemoteHttpResult<readonly PendingEnrollment[]>>
  readonly createEnrollment: (replaces?: string) => Promise<RemoteHttpResult<CreateEnrollmentResponse>>
  readonly revokeEnrollment: (enrollmentID: string) => Promise<RemoteHttpResult<void>>
  readonly revokeDevice: (deviceID: string) => Promise<RemoteHttpResult<void>>
  readonly setDeviceAlias: (deviceID: string, alias: string | null) => Promise<RemoteHttpResult<DeviceAliasResponse>>
  readonly connect: (deviceID: string) => void
  readonly disconnect: () => void
  readonly selectSession: (sessionID: string) => Promise<void>
  readonly leaveRemovedSession: (sessionID: string) => void
  readonly watchInteraction: (enabled: boolean) => void
  readonly revealInteraction: (revealed: boolean) => void
  readonly refreshInteraction: () => void
  readonly stopInteraction: (generation: string) => void
  readonly resumeInteraction: (generation: string) => void
  readonly steerInteraction: (generation: string, text: string) => Promise<boolean>
  readonly pauseInteraction: (generation: string) => void
  readonly stopInteractionAction: (generation: string) => void
  readonly watchTeam: (enabled: boolean) => void
  readonly watchFamilyActivity: (enabled: boolean) => void
  readonly loadMoreTeam: () => Promise<void>
  readonly loadTeamControls: (refresh?: boolean | "shells") => Promise<void>
  readonly loadSelectedSubagentEconomics: () => Promise<void>
  readonly loadMoreSideChats: () => Promise<void>
  readonly readSessionSkills: (scope: SkillScope, signal: AbortSignal) => Promise<SessionSkillsState>
  readonly readSkillConflicts: (scope: SkillScope, signal: AbortSignal) => Promise<readonly SkillPair[]>
  readonly resolveSkillConflict: (scope: SkillScope, winner: string, loser: string) => Promise<TeamResult>
  readonly archiveSession: (sessionID: string, archived: boolean, options?: { readonly removed?: boolean }) => Promise<TeamResult>
  readonly restoreSession: (sessionID: string) => Promise<TeamResult>
  readonly renameSession: (sessionID: string, title: string) => Promise<TeamResult>
  readonly forkSession: (sessionID: string, messageID?: string) => Promise<TeamResult & { readonly sessionID?: string }>
  readonly moveSession: (sessionID: string, workspaceID: string) => Promise<TeamResult>
  readonly messageSubagent: (childID: string, text: string, delivery?: "steer" | "queue") => Promise<TeamResult>
  readonly resumeSubagent: (childID: string) => Promise<TeamResult>
  readonly removeSubagent: (childID: string) => Promise<TeamResult>
  readonly restoreSubagent: (childID: string) => Promise<TeamResult>
  readonly removeTeamShell: (shellID: string) => Promise<TeamResult>
  readonly restoreTeamShell: (shellID: string) => Promise<TeamResult>
  readonly restartTeamShell: (shellID: string, expectedPid?: number) => Promise<TeamResult>
  readonly cancelSubagent: (childID: string) => Promise<{ readonly status: "ok" | "failed" | "unknown"; readonly message: string }>
  readonly answerSubagent: (childID: string, questionID: string, text: string) => Promise<{ readonly status: "ok" | "failed" | "unknown"; readonly message: string }>
  readonly pinSubagent: (childID: string, pinned: boolean) => Promise<{ readonly status: "ok" | "failed" | "unknown"; readonly message: string }>
  readonly pinSession: (sessionID: string, pinned: boolean) => Promise<{ readonly status: "ok" | "failed" | "unknown"; readonly message: string }>
  readonly deleteSession: (sessionID: string) => Promise<{ readonly status: "ok" | "failed" | "unknown"; readonly message: string }>
  readonly continueRecovery: (childID: string) => Promise<{ readonly status: "ok" | "failed" | "unknown"; readonly message: string }>
  readonly killTeamShell: (shellID: string, expectedPid?: number) => Promise<TeamResult>
  readonly teamShellOutput: (ownerID: string, shellID: string, cursor?: number) => Promise<{ readonly command?: string; readonly status?: string; readonly text: string; readonly cursor: number; readonly size: number; readonly truncated: boolean }>
  readonly createSideChat: () => Promise<{ readonly status: "ok"; readonly sessionID: string } | { readonly status: "failed" | "unknown"; readonly message: string }>
  readonly replyInSession: (sessionID: string, text: string) => Promise<string | undefined>
  readonly selectWorkspace: (workspaceID: string) => void
  readonly refreshSessions: () => void
  readonly searchSessions: (query: string, filter?: "all" | "waiting" | "running" | "idle") => void
  readonly nextSessionsPage: () => Promise<void>
  readonly previousSessionsPage: () => Promise<void>
  readonly setSessionListAnchor: (sessionID: string | undefined) => void
  readonly setDraft: (sessionID: string, text: string) => void
  readonly loadCatalog: (target: CatalogTarget, options?: { readonly refresh?: boolean; readonly quiet?: boolean }) => Promise<void>
  readonly findFiles: (target: CatalogTarget, query: string, limit?: number) => Promise<FileFindResult>
  readonly repositoryRequired?: boolean
  readonly createSession: (input: { readonly workspaceID?: string; readonly agent?: string; readonly model?: ModelRefView; readonly prompt?: SessionCreation["prompt"] }) => Promise<string | undefined>
  readonly retrySessionCreation: () => Promise<string | undefined>
  readonly dismissSessionCreation: () => void
  readonly reloadMessages: () => Promise<void>
  readonly loadOlderMessages: () => Promise<void>
  /** Loads the messages that follow the reader's rows until these meet the newest ones. */
  readonly loadNewerMessages: () => Promise<void>
  /** Loads the rows around one message, or the first rows of the Session, beside the newest ones. False when they can't be shown. */
  readonly openHistoryAt: (messageID?: string) => Promise<boolean>
  /** The next message above `before` that contains `query`, loaded and ready to show. */
  readonly findInHistory: (query: string, before?: string) => Promise<HistoryFind | undefined>
  readonly cancelHistoryJump: () => void
  /** Says which message the reader is at, or nothing while they follow the newest one. */
  readonly readAt: (messageID?: string) => void
  /** Goes back to the newest messages and gives up a jump that is still loading. */
  readonly followLatest: () => void
  /** Reads the recorded compactions once per selection. Only diagnostics ask for them. */
  readonly loadCompactions: () => Promise<void>
  readonly stepCompactions: (step: "older" | "newer") => Promise<void>
  /** Reads a message that is not loaded. A very large one arrives as the part that starts at `offset`. */
  readonly loadOversizedMessage: (messageID: string, offset?: number) => Promise<void>
  readonly loadImageSource: (input: { readonly deviceID: string; readonly sessionID: string; readonly digest: string; readonly mime: string }) => Promise<string>
  readonly resolveArtifact: (input: { readonly deviceID: string; readonly sessionID: string; readonly path?: string; readonly artifactID?: string; readonly subpath?: string }, signal: AbortSignal) => Promise<{
    readonly artifactID: string
    readonly ownerSessionID: string
    readonly runID?: string
    readonly displayName: string
    readonly resolvedPath: string
    readonly kind: string
    readonly mime: string
    readonly size: number
    readonly modifiedMs: number
    readonly revision: string
    readonly status: string
    readonly reportEntry?: string
    readonly entryCount?: number
    readonly actions: readonly string[]
  }>
  readonly listArtifact: (input: { readonly deviceID: string; readonly sessionID: string; readonly artifactID?: string; readonly path?: string; readonly subpath?: string; readonly filter?: string; readonly kind?: string; readonly cursor?: string; readonly limit?: number }, signal: AbortSignal) => Promise<{
    readonly artifactID: string
    readonly revision: string
    readonly subpath: string
    readonly totalCount: number
    readonly items: readonly {
      readonly path: string
      readonly name: string
      readonly kind: string
      readonly mime: string
      readonly size: number
      readonly modifiedMs: number
      readonly revision: string
      readonly thumbnail?: boolean
    }[]
    readonly nextCursor?: string
    readonly reportEntry?: string
  }>
  readonly readArtifact: (input: { deviceID: string; sessionID: string; path: string; resource?: string; artifactID?: string; expectedRevision?: string; offset: number; length: number }, signal: AbortSignal) => Promise<{ data: Uint8Array; size: number; revision?: string; mime?: string }>
  readonly loadSessionFile: (input: { readonly deviceID: string; readonly sessionID: string; readonly path: string }, signal: AbortSignal) => Promise<Uint8Array>
  readonly openSessionHtml: (input: { readonly deviceID: string; readonly sessionID: string; readonly path: string }) => Promise<void>
  readonly loadAttachmentFile: (input: { readonly deviceID: string; readonly sessionID: string; readonly digest: string; readonly mime: string; readonly bytes: number }, signal: AbortSignal) => Promise<Blob>
  readonly loadMcpApp: (sessionID: string, messageID: string, callID: string) => Promise<AppView | undefined>
  readonly callMcpAppTool: (sessionID: string, messageID: string, callID: string, tool: string, args?: Record<string, unknown>) => Promise<unknown>
  readonly readMcpAppResource: (sessionID: string, messageID: string, callID: string, uri: string) => Promise<unknown>
  readonly loadShellOutputPage: (shellID: string) => Promise<void>
  readonly sendPrompt: (input: { readonly id?: string; readonly text: string; readonly delivery: "steer" | "queue"; readonly files?: readonly FileAttachmentInput[]; readonly agents?: readonly AgentAttachmentInput[]; readonly skills?: readonly string[]; readonly agent?: string; readonly model?: ModelRefView; readonly forceModelSwitch?: boolean; readonly evidenceCurrent?: () => boolean }) => Promise<boolean>
  readonly runCommand: (input: { readonly command: string; readonly arguments?: string; readonly delivery: "steer" | "queue"; readonly files?: readonly FileAttachmentInput[]; readonly agents?: readonly AgentAttachmentInput[]; readonly agent?: string; readonly model?: ModelRefView; readonly forceModelSwitch?: boolean }) => Promise<boolean>
  readonly activateSkill: (skill: string) => Promise<boolean>
  readonly compactSession: () => Promise<boolean>
  readonly cancelUpload: () => void
  readonly switchModel: (model: ModelRefView | undefined) => Promise<boolean>
  readonly switchAgent: (agent: string) => Promise<boolean>
  readonly retryMutation: (id: string) => Promise<void>
  readonly dismissMutation: (id: string) => void
  readonly dismissMutationToast: (id: string) => void
  readonly readNotification: (id: string) => Promise<void>
  readonly readAllNotifications: () => Promise<void>
  readonly loadMoreNotifications: () => Promise<void>
  readonly reloadNotifications: () => Promise<void>
  readonly interrupt: (expectedSessionID?: string) => Promise<void>
  /** Holds an interrupt for a prompt just sent to the selected Session that is not yet reported running. */
  readonly stopJustSent: (expectedSessionID?: string) => boolean
  readonly readForeground: (sessionID: string, signal?: AbortSignal) => Promise<ForegroundCheck>
  readonly interruptForeground: (sessionID: string, revision?: string) => Promise<TeamResult>
  readonly editPendingInput: (messageID: string, expectedRevision: number, text: string) => Promise<string | undefined>
  readonly settlePendingInput: (kind: "remove" | "steer", messageID: string) => Promise<string | undefined>
  readonly deleteMessage: (messageID: string) => Promise<string | undefined>
  readonly rateReply: (messageID: string, rating: ReplyRating | undefined) => Promise<string | undefined>
  readonly loadScenarios: (messageID?: string) => Promise<void>
  readonly saveScenario: (key: ScenarioKey, scenario: { readonly id?: string; readonly label: string; readonly revision: number; readonly content: ScenarioContent }) => Promise<ScenarioOutcome>
  readonly forkScenario: (key: ScenarioKey, from: string, label: string, id?: string) => Promise<ScenarioOutcome>
  readonly restoreScenario: (key: ScenarioKey, from: string, id?: string) => Promise<ScenarioOutcome>
  readonly regenerateReply: (messageID: string) => Promise<string | undefined>
  readonly dismissPrediction: (sessionID: string, scope: string, source: string) => void
  readonly requestPrediction: (input: { readonly memory: readonly ("repository" | "knowledge")[]; readonly hint?: string }) => Promise<boolean>
  readonly requestPromptGenerate: (input: { readonly mode: "start" | "steer" | "queue" | "goal"; readonly intent: string; readonly memory: readonly ("repository" | "knowledge")[]; readonly workspaceID?: string; readonly agent?: string; readonly model?: ModelRefView }) => Promise<boolean>
  readonly replyPermission: (id: string, reply: "once" | "always" | "reject") => Promise<void>
  readonly replyGuardrail: (id: string, reply: "once" | "always" | "reject") => Promise<void>
  readonly cancelGuardrail: (id: string) => Promise<void>
  readonly retryGuardrail: (id: string) => Promise<void>
  readonly replyForm: (formID: string, answer: Readonly<Record<string, string | number | boolean | readonly string[]>>) => Promise<void>
  readonly cancelForm: (formID: string) => Promise<void>
  readonly setAutonomous: (change: Partial<AutonomyModes>) => Promise<boolean>
  readonly setExecution: (execution: ExecutionMode) => Promise<boolean>
  readonly setDefer: (defer: boolean) => Promise<boolean>
  readonly setNotificationFilter: (filter: NotificationFilter, projectID?: string) => boolean
  readonly reloadNotificationFilter: () => void
  readonly externalAllowed: (sessionID: string | undefined, kind: ExternalKind | undefined) => boolean
  readonly decideReview: (itemID: string, decision: ReviewDecision) => Promise<boolean>
  readonly reloadReview: () => Promise<void>
  readonly setGoal: (text: string) => Promise<boolean>
  readonly stopGoal: () => Promise<void>
  readonly setAutonomy: (autonomy: SessionAutonomyView) => void
  readonly dispose: () => void
}

const defaultBatchMs = 24
const sessionPageSize = 25
const carouselLimit = 10
const sessionsFrameWindowMs = 750
const inventoryCooldownMs = 5_000
const retainedSessionPages = 3
const maxStatusReadRetries = 5
const maxFormReadRetries = 5
const catalogRetryDelaysMs = [1_000, 2_000, 4_000, 8_000, 15_000] as const
const catalogRetryLimit = 12
const transientModelSwitchFailures: ReadonlySet<string> = new Set(["internal_error", "service_unavailable", "agent_unavailable", "rate_limited", "timeout", "not_subscribed"])
const permanentFormReadFailures: ReadonlySet<string> = new Set(["unknown_operation", "invalid_message", "session_not_allowed", "not_found", "unauthorized", "forbidden"])
const historyPageSize = 100
/** Encoded bytes one row and one page may bring, and the pages kept to read less again. */
const historyRowBytes = 2 * 1024 * 1024
const historyPageBytes = 4 * 1024 * 1024
const historyCacheBytes = 8 * 1024 * 1024
/** Live events waiting to be shown, and those held back while a snapshot is read. */
const queuedEventBytes = 1024 * 1024
const heldEventBytes = 8 * 1024 * 1024
/** Pages an older device may be asked for to find the rows after the reader's. */
const historySearchPages = 50
const conditionalHeadSupported = remotePayloadCodecs.get("session.snapshot")?.request.schema.fields.some((field) =>
  field.name === "query" && field.fieldKind === "message" && field.message.fields.some((parameter) => parameter.name === "knownHead")) === true
const selectedLogRowLimit = 20_000
const newestLogSpan = 512
const noticeTitleReads = 8
const noticeUnavailableMessage = "Some notifications could not be saved. Stored unread notifications remain available."
const noticeUnreadableMessage = "Notifications could not be read from the relay."

/** One shell-output request reads at most the local default page; the device bounds it again. */
const shellOutputPageLimit = 65_536
const notConnectedPage = "The relay connection is not open."
const unreadablePage = "The device returned an output page this client cannot read."

/**
 * Replay window for one snapshot read: live events received while the canonical
 * snapshot is in flight are re-applied on top of it. Only the read that opened a
 * window closes it, so a superseded read cannot drop the current window.
 */
type HeadValidator = {
  readonly token: string
  readonly deviceID: string
  readonly sessionID: string
  readonly sourceEpoch: string
  readonly limit: number
  readonly before?: string
}

type HydrationWindow = {
  readonly sessionID: string
  readonly startedAt: number
  readonly archiveEpoch: number
  readonly validator?: HeadValidator
  readonly controller: AbortController
  readonly completion: ReturnType<typeof Promise.withResolvers<void>>
  readonly owns: () => boolean
  readonly events: unknown[]
  bytes: number
  readonly streamed: ReadonlyMap<string, string>
  overflow?: boolean
  repair?: boolean
}

/** Where a history page starts. Without a place it is the newest one. */
type HistoryPlace = { readonly before?: string; readonly after?: string; readonly around?: string; readonly oldest?: true; readonly search?: string }
export type HistoryFind = { readonly status: "found"; readonly id: string } | { readonly status: "none" } | { readonly status: "unsupported" } | { readonly status: "stopped"; readonly error: string }
type LiveStream = {
  readonly owner: RemoteTransport
  readonly subscriptions: Map<string, string>
  readonly token: number
  readonly sessionID: string
  readonly id: string
}

const publicDurableVersions = new Map<string, number>(Object.entries(durableVersions))

function isLoggedExecution(event: unknown) {
  const type = typeof event === "object" && event !== null ? Reflect.get(event, "type") : undefined
  return typeof type === "string" && type.startsWith("session.execution.")
}

function isLoggedRecall(event: unknown) {
  const type = typeof event === "object" && event !== null ? Reflect.get(event, "type") : undefined
  return type === "session.cue.detected" || type === "session.recall.recorded"
}

function loggedSequence(event: unknown): number {
  const durable = typeof event === "object" && event !== null ? Reflect.get(event, "durable") : undefined
  const seq = typeof durable === "object" && durable !== null ? Reflect.get(durable, "seq") : undefined
  return typeof seq === "number" ? seq : 0
}

function pendingTranscriptMessage(message: RemoteMessageView): boolean {
  return message.kind === "oversized" && message.state === "pending" ||
    message.kind === "user" && message.state === "pending" || message.kind === "synthetic" && message.pending === true
}

function sessionLogPosition(event: unknown, sessionID: string): number | null | undefined {
  if (typeof event !== "object" || event === null || Array.isArray(event)) return undefined
  const type = Reflect.get(event, "type")
  if (typeof type !== "string") return undefined
  const marker = type === "log.synced"
  const position = marker ? event : Reflect.get(event, "durable")
  if (typeof position !== "object" || position === null || Array.isArray(position) || Reflect.get(position, "aggregateID") !== sessionID) return undefined
  if (!marker) {
    const version = publicDurableVersions.get(type)
    if (version === undefined || Reflect.get(position, "version") !== version) return undefined
  }
  const seq = Reflect.get(position, "seq")
  if (marker && seq === undefined) return null
  return typeof seq === "number" && Number.isSafeInteger(seq) && seq >= 0 ? seq : undefined
}

/**
 * Optional active-session read. It is not part of the shared operation list yet,
 * so an unsupported relay answer is ignored and `running` simply stays unknown.
 */
/** Live fragments carry no durable envelope; durable boundaries always do. */
function isEphemeralEvent(payload: unknown): boolean {
  return typeof payload === "object" && payload !== null && !("durable" in payload)
}

// Only consecutive ephemeral fragments for the same part are interchangeable.
function textDelta(event: unknown) {
  if (typeof event !== "object" || event === null || "durable" in event ||
    !("type" in event) || (event.type !== "session.text.delta" && event.type !== "session.reasoning.delta") ||
    !("data" in event) || typeof event.data !== "object" || event.data === null) return
  const data = event.data
  if (!("assistantMessageID" in data) || typeof data.assistantMessageID !== "string" ||
    !("ordinal" in data) || !Number.isSafeInteger(data.ordinal) ||
    !("delta" in data) || typeof data.delta !== "string") return
  const metadata: unknown = Reflect.get(event, "metadata")
  const offset: unknown = typeof metadata === "object" && metadata !== null ? Reflect.get(metadata, "ycoding.offset") : undefined
  return { type: event.type, epoch: Reflect.get(event, "sourceEpoch"), id: data.assistantMessageID,
    ordinal: data.ordinal, delta: data.delta, offset: typeof offset === "number" ? offset : undefined, event, data }
}

const offlineProbeMs = 2_000
const offlineProbeCapMs = 60_000
const publishDoneNames: Readonly<Record<number, string>> = {
  [MOQ_PUBLISH_DONE_INTERNAL_ERROR]: "INTERNAL_ERROR",
  [MOQ_PUBLISH_DONE_UNAUTHORIZED]: "UNAUTHORIZED",
  [MOQ_PUBLISH_DONE_TRACK_ENDED]: "TRACK_ENDED",
  [MOQ_PUBLISH_DONE_GOING_AWAY]: "GOING_AWAY",
  [MOQ_PUBLISH_DONE_TOO_FAR_BEHIND]: "TOO_FAR_BEHIND",
}
/** Refusals that name the Session itself; they are retried only when the machine reconnects or its inventory changes. */
const sessionRefusals: ReadonlySet<string> = new Set(["not_found", "unauthorized", "forbidden", "session_not_allowed", "invalid_message", "subagent_read_only"])
function artifactFailure(outcome: Exclude<RemoteRequestOutcome, { status: "ok" }>, video: boolean) {
  if (outcome.status === "unavailable") return new Error(outcome.reason)
  if (!video) return new Error(outcome.error.message)
  return new Error(["forbidden", "unauthorized", "session_not_allowed"].includes(outcome.error.code) ? "Video access denied"
    : outcome.error.code === "not_found" ? "Video not found" : "Video read failed")
}
type LiveRecoveryMode = "reconnect" | "interrupted" | "catch-up" | "transfer-limit"
type LiveRecovery = {
  readonly connection: Map<string, string>
  readonly token: number
  mode: LiveRecoveryMode
  again: boolean
  subscribed: boolean
  run: Promise<void>
}
const unreadableSnapshot: LiveCause = { stage: "snapshot", code: "unreadable", message: "The session snapshot was not readable." }
const refusalCause = (stage: string, outcome: Exclude<RemoteRequestOutcome, { status: "ok" }>): LiveCause =>
  outcome.status === "unavailable"
    ? { stage, code: outcome.reason, message: describeOutcome(outcome, "Live updates") }
    : { stage, code: outcome.error.code, message: outcome.error.message }
const sendRetryBaseMs = 200
const sendRetryCapMs = 10_000
const tooFarBehindBackoffsMs = [0, 500, 1_000, 2_000, 5_000] as const

export function createRemoteStore(options: RemoteStoreOptions): RemoteStore {
  const schedule = options.schedule ?? ((callback, ms) => {
    const handle = setTimeout(callback, ms)
    return () => clearTimeout(handle)
  })
  const now = options.now ?? (() => Date.now())
  const monotonicNow = options.monotonicNow ?? (() => performance.now())
  const latency = createLatencyDiagnostics(now)
  const storage = options.storage ?? browserStorage()
  const browser = options.window ?? (typeof window === "undefined" ? undefined : window)
  const createMessageID = options.createMessageID ?? defaultMessageID
  const deviceName = (deviceID: string) => {
    const device = container.state.devices.find((entry) => entry.id === deviceID)
    return device && device.alias !== undefined ? displayDeviceName(device) : options.deviceName?.(deviceID) ?? deviceID
  }
  const delivery = options.notificationDelivery ?? createNotificationDelivery({ externalAllowed: (sessionID, kind) => externalAllowed(sessionID, kind) })
  const queryClient = options.queryClient ?? createRemoteQueryClient()
  const noticeTitleCacheLimit = NOTICE_WINDOW + 50
  const noticeTitleRetryBaseMs = 5_000
  const noticeTitleRetryMaxMs = 30_000
  const confirmedModelSwitchLimit = 64
  const sealedPartsLimit = 1024
  const unloadedLimit = 512
  const deletedSessionLimit = 512
  const deletedSessionIDs = new Set<string>()
  const lifecycleSequences = new Map<string, number>()
  const acceptLifecycle = (id: string, seq: unknown, detailed = false) => {
    if (seq === undefined) return true
    if (typeof seq !== "number" || !Number.isSafeInteger(seq) || seq < 0) return false
    const last = lifecycleSequences.get(id)
    if (last !== undefined && seq <= last) return detailed && seq === last
    if (!detailed && container.state.view?.id === id && seq <= (container.state.view.watermark ?? -1)) return false
    lifecycleSequences.delete(id)
    lifecycleSequences.set(id, seq)
    for (const oldest of lifecycleSequences.keys()) {
      if (lifecycleSequences.size <= deletedSessionLimit) break
      lifecycleSequences.delete(oldest)
    }
    return true
  }
  const removing = new Map<string, ReadonlySet<string>>()
  const lifecycleChecks = new Map<string, () => void>()
  const cancelLifecycleCheck = (key: string) => {
    lifecycleChecks.get(key)?.()
    lifecycleChecks.delete(key)
  }
  const clearLifecycleChecks = () => {
    for (const cancel of lifecycleChecks.values()) cancel()
    lifecycleChecks.clear()
  }
  const archiveIntents = new Map<string, { readonly archived: boolean; readonly removed: boolean; checking: boolean }>()
  const checkingArchive = "Session change unconfirmed. Check the original Session. No command was repeated."
  const archiveNotice = () => Array.from(archiveIntents.values()).some(intent => intent.checking) ? checkingArchive : undefined
  const clearArchiveIntent = (id: string) => {
    cancelLifecycleCheck(`archive:${id}`)
    if (archiveIntents.delete(id) && container.state.sessionListNotice === checkingArchive) setState({ sessionListNotice: archiveNotice() })
  }
  const notificationTitles = new Map<string, string>()
  const activeNoticeTitleReads = new Map<string, AbortController>()
  const noticeTitleQueue = new Map<string, { readonly until: number; readonly delay: number }>()
  let noticeTitleTimer: { readonly at: number; readonly cancel: () => void } | undefined
  let noticeFault = false

  const capSet = (set: Set<string>, limit: number) => {
    for (const oldest of set) {
      if (set.size <= limit) break
      set.delete(oldest)
    }
    return set
  }

  const recordDeletedSession = (owner: RemoteTransport | undefined, sessionID: string) => {
    if (!owner || owner !== transport) return
    cancelLifecycleCheck(`delete:${sessionID}`)
    deletedSessionIDs.delete(sessionID)
    deletedSessionIDs.add(sessionID)
    capSet(deletedSessionIDs, deletedSessionLimit)
    clearArchiveIntent(sessionID)
  }

  const isDeletedSession = (owner: RemoteTransport | undefined, sessionID: string) =>
    owner !== undefined && owner === transport && deletedSessionIDs.has(sessionID)

  const removingSession = (id: string) => {
    for (const family of removing.values()) if (family.has(id)) return true
    return false
  }
  const hiddenSession = (id: string) => deletedSessionIDs.has(id) || removingSession(id)
  const hiddenSessionIDs = () => Array.from(new Set([...deletedSessionIDs, ...Array.from(removing.values()).flatMap(family => Array.from(family))]))

  const recordConfirmedModelSwitch = (
    current: Readonly<Record<string, { readonly revision: number; readonly model: ModelRefView }>> | undefined,
    sessionID: string,
    model: ModelRefView,
  ): Readonly<Record<string, { readonly revision: number; readonly model: ModelRefView }>> => {
    const entries = Object.entries(current ?? {}).filter(([id]) => id !== sessionID)
    entries.push([sessionID, { revision: (current?.[sessionID]?.revision ?? 0) + 1, model }])
    return Object.fromEntries(entries.slice(-confirmedModelSwitchLimit))
  }

  const container = new Store<RemoteStoreState>({
    connection: { kind: "loading" },
    devices: [],
    advertised: [],
    hiddenSessionIDs: [],
    deletedSessionIDs: [],
    sessions: [],
    carouselSessions: [],
    carouselStatus: "idle",
    catalogs: {},
    sessionGroups: [],
    sessionQuery: "",
    sessionFilter: "all",
    sessionListStatus: "idle",
    sessionRowsStale: false,
    sessionPageLoading: false,
    sessionPaginationLoading: false,
    sessionHasNext: false,
    sessionHasPrevious: false,
    drafts: {},
    dismissedPredictions: [],
    confirmedModelSwitches: {},
    generation: 0,
    mutations: [],
    mutationToasts: [],
    teamCues: [],
    notifications: [],
    noticeSync: { status: "idle", total: 0, loaded: 0, hidden: 0, loadingMore: false, message: undefined },
    transport: { kind: "idle" },
    latencySync: "idle",
    notificationFilter: readFilter(storage),
    projectNotificationFilters: readProjectFilters(storage),
    telemetryConsent: { status: "loading" },
    unhandledEvents: 0,
  })
  let transport: RemoteTransport | undefined
  const pendingLatency: RemoteLatencySample[] = []
  let cancelLatencyUpload: (() => void) | undefined
  let latencyUpload: { readonly owner: RemoteTransport; readonly deviceID: string } | undefined
  let latencyUnsupported = false
  let pagedHistory = false
  let historyRows = new Set<string>()
  let reader: string | undefined
  let snapshotsApplied = 0
  let newerRead: AbortController | undefined
  let jump: AbortController | undefined
  let refreshingHead = false
  /** Pages of a device that only reads on from its own cursors, by their first row, and which page follows a last row. */
  const olderPages = new Map<string, { readonly before?: string; readonly request?: string }>()
  const followingPages = new Map<string, string>()
  const olderEdges: HistoryEdges = { before: (message) => olderPages.get(message.id)?.before, after: (message) => followingPages.has(message.id) }
  const edges = () => transport?.hasMatchingContract() === false ? olderEdges : storedEdges
  const historyChanges = new HistoryChanges()
  /** Replies that left the loaded part. Late text for them must not start a second row. */
  let unloaded = new Set<string>()
  let headValidator: HeadValidator | undefined
  const segmentPages = new Map<string, TranscriptPage>()
  const assembled = new WeakMap<object, ReadonlyMap<string, TranscriptPage>>()
  const verifiedRows = new WeakMap<object, RemoteMessageView>()
  const projectedSnapshot = (payload: unknown): SessionSnapshot | undefined => {
    const snapshot = readSnapshot(payload, typeof payload === "object" && payload !== null && assembled.has(payload) ? verifiedRows : undefined)
    if (snapshot === undefined) return undefined
    const messages = shortenPage(snapshot.messages)
    return messages === snapshot.messages ? snapshot : { ...snapshot, messages }
  }
  /** Keeps the parts already on screen when their rows are read again. */
  const keepParts = (messages: readonly RemoteMessageView[], shown: readonly RemoteMessageView[] = []) => {
    const parts = new Map(shown.flatMap((message) => {
      const reader = messageReader(message)
      return reader && (reader.part !== undefined || reader.state === "loading") ? [[message.id, reader] as const] : []
    }))
    return parts.size === 0 ? messages : messages.map((message) => {
      const reader = parts.get(message.id)
      if (!reader || messageReader(message)?.state !== "parts") return message
      return message.kind === "assistant" ? { ...message, shortened: reader } : reader
    })
  }
  let segmentDepth = 0
  const rememberPages = (value: unknown, older: boolean) => {
    const pages = typeof value === "object" && value !== null ? assembled.get(value) : undefined
    if (!older) segmentPages.clear()
    if (!pages) { if (!older) segmentDepth = 0; return }
    segmentDepth = older ? segmentDepth + pages.size : pages.size
    for (const [cursor, page] of pages) { segmentPages.delete(cursor); segmentPages.set(cursor, page) }
    let resident = Array.from(segmentPages.values()).reduce((sum, page) => sum + page.size, 0)
    for (const [cursor, page] of segmentPages) {
      if (resident <= historyCacheBytes) break
      segmentPages.delete(cursor)
      resident -= page.size
    }
  }
  const oversizedReads = new Map<string, AbortController>()
  const imageSources = new Map<string, { readonly mime: string; readonly controller: AbortController; readonly promise: Promise<string>; readonly size?: number }>()
  let imageScope: { readonly deviceID: string; readonly sessionID: string } | undefined
  const clearImageSources = () => {
    imageSources.forEach((entry) => entry.controller.abort())
    imageSources.clear()
    imageScope = undefined
  }
  let activeUpload: { readonly controller: AbortController; readonly mutationID?: string; cancelledByUser: boolean } | undefined
  let selectionToken = 0
  let selectionReads = new AbortController()
  let reconcilingSession: { readonly token: number } | undefined
  const submittedGoals = new Map<string, { generation: number; text: string }>()
  const goalsInFlight = new Map<string, symbol>()
  let selectionReadyToken: number | undefined
  let selectionFailedToken: number | undefined
  let teamWatching = false
  const childAnswers = new Set<string>()
  const recoveryContinues = new Set<string>()
  let teamWatchToken = 0
  let teamShellRead: { readonly owner: RemoteTransport; readonly rootID: string; readonly token: number
    readonly controller: AbortController; again: boolean; run: Promise<void> } | undefined
  let openedTeamShell: { readonly rootID: string; readonly ownerID: string; readonly shellID: string; readonly token: number } | undefined
  let activityWatching = false
  let familyRead: { readonly controller: AbortController; again: boolean } | undefined
  let teamRead: { readonly owner: RemoteTransport; readonly token: number; readonly rootID: string; readonly watchToken: number; readonly controller: AbortController } | undefined
  type TeamRefresh = "all" | "office"
  let pendingTeamRead: { readonly owner: RemoteTransport; readonly token: number; readonly rootID: string; readonly watchToken: number; readonly refresh?: TeamRefresh } | undefined
  let interruptedTeamRefresh: string | undefined
  let cancelFamilyRefresh: (() => void) | undefined
  const stopFamilyActivity = () => {
    cancelFamilyRefresh?.()
    cancelFamilyRefresh = undefined
    familyRead?.controller.abort()
    familyRead = undefined
  }
  const shellNoticeMatchesFamily = (notice: unknown, activeSessionID: string | undefined, team: TeamView | undefined): boolean => {
    if (team === undefined || typeof notice !== "object" || notice === null) return false
    if (Reflect.get(notice, "kind") !== "INDEX_NOTICE_SHELL_CHANGED") return false
    const root = Reflect.get(notice, "root_session_id")
    const rootID = typeof root === "string" && root.length > 0 ? root : undefined
    if (rootID !== undefined) return rootID === team.rootID
    const session = Reflect.get(notice, "session_id")
    const sessionID = typeof session === "string" && session.length > 0 ? session : undefined
    if (sessionID === undefined) return true
    return sessionID === team.rootID || sessionID === activeSessionID || team.tasks.some((task) => task.sessionID === sessionID)
  }
  const taskNoticeMatchesFamily = (notice: unknown, team: TeamView): boolean => {
    if (typeof notice !== "object" || notice === null || Reflect.get(notice, "kind") !== "INDEX_NOTICE_TASK") return false
    return Reflect.get(notice, "parent_id") === team.rootID || team.tasks.some((task) => task.sessionID === Reflect.get(notice, "session_id"))
  }
  const stopTeamReads = (selecting = false) => {
    stopFamilyActivity()
    teamWatchToken += 1
    const team = container.state.team
    interruptedTeamRefresh = selecting && team && (team.refreshing || pendingTeamRead?.refresh || interruptedTeamRefresh === team.rootID) ? team.rootID : undefined
    pendingTeamRead = undefined
    teamRead?.controller.abort()
    teamRead = undefined
    teamShellRead?.controller.abort()
    teamShellRead = undefined
  }
  let selectedEconomicsRead: { readonly owner: RemoteTransport; readonly token: number; readonly rootID: string; readonly childID: string } | undefined
  let sessionsToken = 0
  let sessionPages: { readonly rows: readonly SessionInfoView[]; readonly previous?: string; readonly next?: string }[] = []
  let sessionListAnchor: string | undefined
  let openRootInfo: SessionInfoView | undefined
  let openRootReconcile: { readonly owner: RemoteTransport; readonly sessionID: string; readonly controller: AbortController } | undefined
  let sessionArchiveEpoch = 0
  const sessionArchiveEdits = new Map<string, { readonly epoch: number; readonly archived: boolean; readonly removed?: boolean; readonly removedAt?: number }>()
  const activeListArchiveEpochs = new Map<object, number>()
  const pruneSessionArchiveEdits = () => {
    if (activeListArchiveEpochs.size === 0) {
      sessionArchiveEdits.clear()
      return
    }
    let minEpoch = Infinity
    for (const epoch of activeListArchiveEpochs.values()) {
      if (epoch < minEpoch) minEpoch = epoch
    }
    for (const [sessionID, edit] of sessionArchiveEdits) {
      if (edit.epoch <= minEpoch) sessionArchiveEdits.delete(sessionID)
    }
  }
  const cancelOpenRootReconcile = () => {
    openRootReconcile?.controller.abort()
    openRootReconcile = undefined
  }
  const recordSessionArchiveEdit = (sessionID: string, archived: boolean, removed?: boolean, removedAt?: number) => {
    const pending = archiveIntents.get(sessionID)
    if (pending && (pending.archived !== archived || !pending.removed || removed === true)) {
      clearArchiveIntent(sessionID)
    }
    if (activeListArchiveEpochs.size > 0) {
      const previous = sessionArchiveEdits.get(sessionID)
      sessionArchiveEpoch += 1
      sessionArchiveEdits.set(sessionID, {
        epoch: sessionArchiveEpoch,
        archived,
        removed: archived ? (removed === true || previous?.removed === true) : false,
        removedAt: archived ? (removedAt ?? previous?.removedAt) : undefined,
      })
    }
    if (openRootReconcile?.sessionID === sessionID) cancelOpenRootReconcile()
  }
  const applySessionArchiveRow = <T extends SessionInfoView>(row: T, archived: boolean, removed?: boolean, removedAt?: number): T => {
    if (!archived) {
      const { removedAt: _removedAt, ...rest } = row
      return { ...rest, archived: false, removed: false } as T
    }
    if (removed === true) return { ...row, archived: true, removed: true, ...(removedAt === undefined ? {} : { removedAt }) }
    return { ...row, archived: true }
  }
  let loadingPage: { readonly token: number; readonly controller: AbortController; invalidated: boolean } | undefined
  let statusReadOwner: RemoteTransport | undefined
  let statusReadPending = false
  let statusReadAttempts = 0
  let cancelFormRead: (() => void) | undefined
  let catalogGeneration = 0
  let recoveries = 0
  const recoveryWaiters = new Set<{ readonly dashboard: boolean; readonly settle: (recovered: boolean) => void }>()
  const catalogSources = new Map<string, { epoch?: string; location?: string }>()
  const catalogReads = new Map<string, Promise<void>>()
  const catalogRetries = new Map<string, { attempt: number; cancel?: () => void }>()
  const fileReads = new Map<string, Promise<FileFindResult>>()
  const fileTokens = new Map<string, number>()
  let statusFrameRevision = 0
  let statusBaseline = false
  let statusReloading = false
  let statusReloadLocal = false
  let carouselRefreshPending = false
  let carouselRevision = 0
  let lastStatusReload = -Infinity
  let lastCarouselReload = -Infinity
  let cancelStatusReload: (() => void) | undefined
  let cancelSearch: (() => void) | undefined
  let inventoryRead: { readonly owner: RemoteTransport; queued: boolean; revalidating: boolean } | undefined
  /**
   * Account generation. A `/api/me` read may apply only while the account context it
   * was issued for still owns the store, so a read that settles after sign-out, a
   * rejected credential, a deliberate disconnect, or a newer read cannot restore an
   * account, a device list, or a connection the user has already dropped.
   */
  let accountToken = 0
  let signingOut: Promise<RemoteHttpResult<void>> | undefined
  let aliasWrite: Promise<RemoteHttpResult<DeviceAliasResponse>> | undefined
  let aliasAccountToken: number | undefined
  /**
   * Session this connection is registered to stream. The relay tracks client
   * subscriptions per socket and the agent refcounts them, so an unsubscribe is
   * only valid from the connection that registered it.
   */
  let subscribedSessionID: string | undefined
  let sealed: { readonly sessionID: string; readonly parts: Set<string> } | undefined
  let hydration: HydrationWindow | undefined
  let pendingRead: { readonly sessionID: string; readonly token: number; readonly promoted: Set<string>; readonly retained: Set<string>; readonly refreshIDs: Set<string> } | undefined
  let resyncRead: { readonly stream: LiveStream; run: Promise<void>; again: boolean } | undefined
  let watermarkRead: { readonly stream: LiveStream; readonly controller: AbortController; trailing: boolean } | undefined
  let historyRead: AbortController | undefined
  let liveRecovery: LiveRecovery | undefined
  /**
   * Live file changes that arrive while a ledger read is pending. The read describes
   * the device's ledger at one instant; a record this client applied after the read was
   * issued is newer, so it is re-applied over the read instead of being replaced by it.
   */
  let capturedRead: { readonly sessionID: string; readonly owner: RemoteTransport; readonly token: number; readonly controller: AbortController } | undefined
  let cancelCapturedRefresh: (() => void) | undefined
  let capturedRefreshQueued = false
  let cancelSessionsFrameWindow: (() => void) | undefined
  let sessionsFrameQueued = false
  let lastCapturedRead = -Infinity
  let capturedUnsupported = false
  let todoRead: { readonly sessionID: string; live?: readonly TodoView[] } | undefined
  let compactionRead: { readonly token: number; readonly live: { readonly event: unknown; readonly at: number }[] } | undefined
  let compactionAttemptedToken: number | undefined
  const requestReads = new Set<{ readonly sessionID: string; readonly live: { readonly event: unknown; readonly at: number }[] }>()
  let cancelBatch: (() => void) | undefined
  let queued: { readonly sessionID: string; event: unknown }[] = []
  let queuedBytes = 0
  let lastStatusKind: RemoteTransportStatus["kind"] = "idle"
  let connectionOpened = false
  let offlineDeviceID: string | undefined
  let answeredBy: RemoteTransport | undefined
  let offlineEpisode: { readonly deviceID: string; readonly at: number; attempts: number } | undefined
  let cancelMachineRead: (() => void) | undefined
  let machineReads = 0
  let cancelOfflineProbe: (() => void) | undefined
  let stopOfflineWakeups: (() => void) | undefined
  const subscriptions = new Set<{ readonly unsubscribe: () => void }>()

  const reportedRunning = (sessionID: string) => container.state.sessionStatus?.running.has(sessionID) === true ||
    container.state.view?.id === sessionID && container.state.view.status === "running"

  const forgetJustSent = (sessionID: string, id?: string) => {
    const sent = container.state.justSent?.[sessionID]
    if (!sent || id !== undefined && sent.id !== id) return
    setState({ justSent: Object.fromEntries(Object.entries(container.state.justSent ?? {}).filter(([key]) => key !== sessionID)) })
  }

  const foregroundOrigin = (sessionID: string) => {
    const state = container.state
    const session = state.selectedSessionInfo
    const view = state.view
    if (!state.owner?.id || !state.activeDeviceID || !state.devices.some(device => device.id === state.activeDeviceID && device.status === "active") ||
      sessionID !== state.activeSessionID || session?.id !== sessionID || session.parentID !== undefined || session.archived || session.removed ||
      state.hiddenSessionIDs?.includes(sessionID) || state.deletedSessionIDs?.includes(sessionID) || view?.id !== sessionID || view.archived || view.removed ||
      !view.sourceEpoch?.trim() || !boundPlacement(session.scope, view.scope) || !state.live?.verified || state.live.sessionID !== sessionID) return undefined
    return JSON.stringify([state.owner.id, state.activeDeviceID, state.generation, selectionToken, view.sourceEpoch, sessionID])
  }

  let foregroundConnection = new AbortController()
  let foregroundStream: LiveStream | undefined
  let foregroundEnds = 0
  const stoppingRuns = new Set<string>()
  const stoppedRuns = new Map<string, string>()
  const foregroundReady = (sessionID: string) => {
    const state = container.state
    return foregroundStream?.sessionID === sessionID && ownsStream(foregroundStream) && state.live?.status === "live" &&
      !state.live.cause && state.history?.status !== "stale" &&
      state.transport.kind === "open" && state.connection.kind === "connected" && subscribedSessionID === sessionID &&
      transport?.hasMatchingContract() === true && state.owner !== undefined && state.owner.expiresAt > now()
  }
  const readForeground = async (sessionID: string, signal?: AbortSignal): Promise<ForegroundCheck> => {
    const origin = foregroundOrigin(sessionID)
    const stream = foregroundStream
    if (!origin || !stream || !foregroundReady(sessionID)) return { error: "Reconnect to a current machine to verify this run." }
    const ends = foregroundEnds
    const lifetime = AbortSignal.any([selectionReads.signal, foregroundConnection.signal, ...(signal ? [signal] : [])])
    const result = await stream.owner.request("session.family.activity", {
      sessionID, input: { sessionIDs: [] }, signal: lifetime, timeoutMs: 5_000,
    }).catch(() => undefined)
    if (!lifetime.aborted && ownsStream(stream) && queued.length) flush()
    if (lifetime.aborted || ends !== foregroundEnds || !ownsStream(stream) || origin !== foregroundOrigin(sessionID) || !foregroundReady(sessionID))
      return { error: "The selected target changed. Check its status first." }
    if (!result) return { error: "Couldn’t check the run. Try again." }
    if (result.status !== "ok") return { error: describeOutcome(result, "Run check") }
    const rows = result.value && typeof result.value === "object" && "data" in result.value ? result.value.data : undefined
    const root: unknown = Array.isArray(rows) && rows.length === 1 ? rows[0] : undefined
    if (root && typeof root === "object" && "sessionID" in root && root.sessionID === sessionID && "executing" in root) {
      if (root.executing === false) return {}
      if (root.executing === true && "executionID" in root && typeof root.executionID === "string" && root.executionID.trim() && root.executionID.length <= 128) {
        const revision = JSON.stringify(["foreground", origin, root.executionID])
        return { run: { sessionID, revision, executionID: root.executionID } }
      }
    }
    return { error: "The machine couldn’t verify the current run." }
  }
  const interruptForeground = async (sessionID: string, revision?: string, sentID?: string): Promise<TeamResult> => {
    const origin = foregroundOrigin(sessionID)
    const state = container.state
    const scope = currentScope()
    if (!origin || !scope || !foregroundReady(sessionID)) return { status: "failed", message: "Reconnect to verify this run." }
    const key = JSON.stringify([state.owner?.id, scope.deviceID, sessionID])
    if (stoppingRuns.has(key) || state.mutations.some(item => item.sessionID === sessionID && item.kind === "interrupt" && item.state !== "failed"))
      return { status: "failed", message: "A stop request is already pending." }
    const signal = AbortSignal.any([selectionReads.signal, foregroundConnection.signal])
    const ends = foregroundEnds
    stoppingRuns.add(key)
    try {
      const check = await readForeground(sessionID, signal)
      const run = check.run
      if (!run || signal.aborted || ends !== foregroundEnds || foregroundOrigin(sessionID) !== origin || !foregroundReady(sessionID) ||
        revision !== undefined && run.revision !== revision || sentID !== undefined && container.state.justSent?.[sessionID]?.id !== sentID)
        return { status: "failed", message: check.error ?? "The selected target changed or can’t be verified. Check its status first." }
      if (stoppedRuns.get(key) === run.executionID) return { status: "failed", message: "Stop already requested. Check the updated status." }
      const result = await link.request(scope, "session.interrupt", {
        sessionID, signal, input: { signalOnly: true, expectedExecutionID: run.executionID },
      }).catch(() => undefined)
      const unknown = !result || result.status === "unknown" || result.status === "failed" &&
        (result.error.code === "outcome_unknown" || result.error.code === "service_unavailable" || result.error.code === "internal_error") ||
        result.status === "unavailable" && (result.reason === "connection-changed" || result.reason === "cancelled")
      if (unknown || result?.status === "ok") {
        stoppedRuns.delete(key)
        stoppedRuns.set(key, run.executionID)
        if (stoppedRuns.size > 128) stoppedRuns.delete(stoppedRuns.keys().next().value!)
      }
      if (unknown || !result) return { status: "unknown", message: `${result?.status === "failed" ? result.error.message : "Stop was not confirmed."} Check this run on the machine. Nothing was resent.` }
      return result.status === "ok" ? { status: "ok", message: "Stop request accepted. Check the updated status." }
        : { status: "failed", message: describeOutcome(result, "Stop run") }
    } finally { stoppingRuns.delete(key) }
  }

  const releaseStops = () => {
    for (const [sessionID, sent] of Object.entries(container.state.justSent ?? {})) {
      const running = reportedRunning(sessionID)
      if (!sent.stop) {
        if (running) forgetJustSent(sessionID, sent.id)
        continue
      }
      if (container.state.justSent?.[sessionID]?.id !== sent.id) continue
      if (sent.foreground) {
        if (sent.origin !== foregroundOrigin(sessionID)) {
          forgetJustSent(sessionID, sent.id)
          continue
        }
        if (sent.checking || !sent.woken && !(sent.admitted && running)) continue
        setState({ justSent: { ...container.state.justSent, [sessionID]: { ...sent, checking: true } } })
        void interruptForeground(sessionID, undefined, sent.id).then(result => {
          forgetJustSent(sessionID, sent.id)
          if (sent.origin === foregroundOrigin(sessionID) && !selectionReads.signal.aborted) setState({ notice: result.message })
        })
        continue
      }
      if (!running && !sent.woken) continue
      forgetJustSent(sessionID, sent.id)
      void request({ id: `interrupt_${createMessageID()}`, kind: "interrupt", label: "Interrupt", state: "sending", sessionID,
        operation: "session.interrupt", input: { signalOnly: true } }, { sessionID })
    }
  }

  const catalogLocation = (info?: SessionInfoView) => info?.directory === undefined ? undefined
    : JSON.stringify([info.projectID, info.directory, info.workspaceID])
  const setState = (change: Partial<RemoteStoreState>, confirmedHead?: HeadValidator) => {
    const patch = Object.hasOwn(change, "notice") ? { noticeKind: undefined, ...change } : change
    if (Object.hasOwn(patch, "view") && (patch.view === undefined || patch.view.id !== container.state.view?.id) ||
      Object.hasOwn(patch, "activeDeviceID") && patch.activeDeviceID !== container.state.activeDeviceID) {
      sealed = undefined
      segmentPages.clear()
      segmentDepth = 0
    }
    if (confirmedHead !== undefined ||
      Object.hasOwn(patch, "view") && (patch.view?.messages !== container.state.view?.messages || patch.view?.sourceEpoch !== container.state.view?.sourceEpoch) ||
      Object.hasOwn(patch, "history") && patch.history?.before !== container.state.history?.before) headValidator = confirmedHead
    const sessionID = patch.selectedSessionInfo?.id ?? patch.view?.id
    if (sessionID && catalogSources.size) {
      const key = catalogKey({ sessionID })
      const source = catalogSources.get(key)
      if (source) {
        const info = patch.selectedSessionInfo?.id === sessionID ? patch.selectedSessionInfo : undefined
        const location = (info ? catalogLocation(info) : undefined) ?? source.location
        const epoch = patch.view?.id === sessionID ? patch.view.sourceEpoch ?? source.epoch : source.epoch
        catalogSources.set(key, { location, epoch })
        if (source.location !== undefined && location !== source.location || source.epoch !== undefined && epoch !== source.epoch) {
          catalogReads.delete(key)
          catalogReads.delete(`commands:${key}`)
          fileTokens.set(key, (fileTokens.get(key) ?? 0) + 1)
          const catalogs = { ...container.state.catalogs }
          delete catalogs[key]
          container.setState(previous => ({ ...previous, ...patch, catalogs }))
          void api.loadCatalog({ sessionID })
          return
        }
      }
    }
    container.setState((previous) => ({ ...previous, ...patch }))
    if (patch.view !== undefined || patch.sessionStatus !== undefined || patch.justSent !== undefined) releaseStops()
  }

  const interaction = createInteractionControl((value) => setState({ interaction: value }))
  let interactionWatching = false
  let interactionToken: number | undefined
  let interactionScope: { readonly deviceID: string; readonly sessionID: string; readonly token: number } | undefined
  let interactionOwner: { readonly transport: RemoteTransport; readonly token: number } | undefined
  const syncInteraction = () => {
    const owner = transport
    const deviceID = container.state.activeDeviceID
    const sessionID = container.state.activeSessionID
    const token = selectionToken
    const sameTarget = interactionScope !== undefined && interactionScope.deviceID === deviceID && interactionScope.sessionID === sessionID && interactionScope.token === token
    if (!interactionWatching || !deviceID || !sessionID || interactionToken !== token) {
      if (interactionOwner || interactionScope) interaction.setSource()
      interactionOwner = undefined
      interactionScope = undefined
      return
    }
    if (!owner || container.state.transport.kind !== "open" || subscribedSessionID !== sessionID) {
      if (interactionOwner) interaction.setSource(undefined, { preserve: sameTarget })
      else if (!sameTarget && interactionScope) interaction.setSource()
      interactionOwner = undefined
      if (!sameTarget) interactionScope = undefined
      return
    }
    if (interactionOwner?.transport === owner && interactionOwner.token === token) return
    interactionOwner = { transport: owner, token }
    interactionScope = { deviceID, sessionID, token }
    interaction.setSource({
      status: async (signal) => {
        const result = await owner.request("session.interaction.status", { sessionID, signal })
        if (result.status === "failed" && result.error.code === "unknown_operation") return "unsupported"
        return result.status === "ok" && typeof result.value === "object" && result.value !== null
          ? readInteractionStatus(Reflect.get(result.value, "data")) ?? "error" : "error"
      },
      detail: async (signal) => {
        const result = await owner.request("session.interaction.detail", { sessionID, signal })
        if (result.status === "failed" && result.error.code === "unknown_operation") return {}
        return result.status === "ok" && typeof result.value === "object" && result.value !== null ? Reflect.get(result.value, "data") : undefined
      },
      preview: async (generation, signal) => {
        const result = await owner.request("session.interaction.preview", { sessionID, input: { generation }, signal })
        return result.status === "ok" && typeof result.value === "object" && result.value !== null ? Reflect.get(result.value, "data") : undefined
      },
      stop: async (generation) => {
        const result = await owner.request("session.interaction.stop", { sessionID, input: { generation } })
        if (result.status !== "ok") throw new Error("Interaction Stop was not confirmed")
      },
      resume: async (generation) => {
        const result = await owner.request("session.interaction.resume", { sessionID, input: { generation } })
        if (result.status !== "ok") throw new Error("Interaction Resume was not confirmed")
      },
      control: async (generation, action, text, requestID, signal) => {
        const input = text === undefined ? { generation, action } : { generation, action, text, source: "typed", requestID }
        const result = await owner.request("session.interaction.control", { sessionID, input, signal })
        if (result.status === "failed") throw new InteractionRejected()
        if (result.status !== "ok") throw new Error("Interaction control was not confirmed")
      },
    }, { preserve: sameTarget })
  }

  const clearPendingLatency = () => {
    cancelLatencyUpload?.()
    cancelLatencyUpload = undefined
    pendingLatency.length = 0
    latencyUpload = undefined
    latencyUnsupported = false
    setState({ latencySync: "idle" })
  }

  const scheduleLatencyUpload = () => {
    const owner = transport
    if (owner === undefined || container.state.transport.kind !== "open" || container.state.telemetryConsent.status !== "enabled" || pendingLatency.length === 0 ||
      cancelLatencyUpload !== undefined || latencyUpload !== undefined || latencyUnsupported) return
    cancelLatencyUpload = schedule(() => {
      cancelLatencyUpload = undefined
      void flushLatency(owner)
    }, options.latencyUploadIntervalMs ?? 10_000)
  }

  const flushLatency = async (owner: RemoteTransport) => {
    if (transport !== owner || container.state.transport.kind !== "open" || container.state.telemetryConsent.status !== "enabled" || latencyUpload !== undefined || pendingLatency.length === 0) return
    const deviceID = container.state.activeDeviceID
    if (deviceID === undefined) return
    const flight = { owner, deviceID }
    latencyUpload = flight
    const samples = pendingLatency.splice(0, RemoteLimits.maxLatencyBatch)
    setState({ latencySync: "saving" })
    const outcome = await owner.request("telemetry.append", { input: { samples } })
    if (latencyUpload !== flight) return
    latencyUpload = undefined
    if (transport !== owner || container.state.activeDeviceID !== deviceID) return
    if (outcome.status === "unavailable") {
      pendingLatency.unshift(...samples)
      pendingLatency.splice(60)
      setState({ latencySync: "waiting" })
      scheduleLatencyUpload()
      return
    }
    if (outcome.status === "failed") {
      if (outcome.error.code === "telemetry_disabled") {
        latencyUnsupported = true
        setState({ telemetryConsent: { status: "disabled" }, latencySync: "failed" })
        void api.readTelemetryConsent()
        return
      }
      pendingLatency.unshift(...samples)
      pendingLatency.splice(60)
      latencyUnsupported = true
      setState({ latencySync: outcome.error.code === "unknown_operation" ? "unsupported" : "failed" })
      return
    }
    if (outcome.status === "unknown") {
      setState({ latencySync: "unknown" })
      scheduleLatencyUpload()
      return
    }
    const accepted = typeof outcome.value === "object" && outcome.value !== null ? Reflect.get(outcome.value, "accepted") : undefined
    setState({ latencySync: accepted === samples.length ? "saved" : "failed" })
    if (accepted !== samples.length) latencyUnsupported = true
    scheduleLatencyUpload()
  }

  latency.subscribe((sample) => {
    if (sample === undefined) {
      cancelLatencyUpload?.()
      cancelLatencyUpload = undefined
      pendingLatency.length = 0
      if (latencyUpload === undefined) setState({ latencySync: "idle" })
      return
    }
    if (container.state.activeDeviceID === undefined || !isRemoteLatencySample(sample)) return
    pendingLatency.push(sample)
    if (pendingLatency.length > 60) pendingLatency.shift()
    scheduleLatencyUpload()
  })

  const cancelCatalogRetries = () => {
    for (const retry of catalogRetries.values()) retry.cancel?.()
    catalogRetries.clear()
  }

  const scheduleCatalogRetry = (target: CatalogTarget, key: string) => {
    const retry = catalogRetries.get(key) ?? { attempt: 0 }
    retry.cancel?.()
    retry.cancel = undefined
    catalogRetries.set(key, retry)
    if (retry.attempt >= catalogRetryLimit) return
    retry.cancel = schedule(() => {
      retry.cancel = undefined
      if (container.state.catalogs[key]?.status === "error") void api.loadCatalog(target, { refresh: true, quiet: true })
    }, catalogRetryDelaysMs[Math.min(retry.attempt, catalogRetryDelaysMs.length - 1)]!)
    retry.attempt += 1
  }

  const invalidateCatalogReads = () => {
    cancelCatalogRetries()
    catalogGeneration += 1
    catalogReads.clear()
    fileReads.clear()
    fileTokens.clear()
  }

  const clearCatalogs = () => {
    invalidateCatalogReads()
    catalogSources.clear()
    setState({ catalogs: {} })
  }

  const catalogTarget = (key: string): CatalogTarget | undefined =>
    key.startsWith("session:") ? { sessionID: key.slice("session:".length) }
      : key.startsWith("workspace:") ? { workspaceID: key.slice("workspace:".length) } : undefined

  const forgetCatalogRetry = (key: string) => {
    catalogRetries.get(key)?.cancel?.()
    catalogRetries.delete(key)
  }

  const refreshCatalogs = () => {
    for (const key of Object.keys(container.state.catalogs)) {
      const target = catalogTarget(key)
      if (target !== undefined) void api.loadCatalog(target, { refresh: true })
    }
  }

  const resumeCatalogRetries = () => {
    for (const [key, retry] of catalogRetries) {
      const target = catalogTarget(key)
      if (target === undefined || retry.attempt < catalogRetryLimit || container.state.catalogs[key]?.status !== "error") continue
      forgetCatalogRetry(key)
      void api.loadCatalog(target, { refresh: true, quiet: true })
    }
  }

  const currentScope = (): QueryScope | undefined =>
    container.state.activeDeviceID === undefined ? undefined : { deviceID: container.state.activeDeviceID, generation: container.state.generation }

  const inScope = (scope: QueryScope) => container.state.activeDeviceID === scope.deviceID && container.state.generation === scope.generation

  const link: RemoteLink = {
    request: async (scope, operation, request) => {
      const owner = transport
      if (!inScope(scope) || owner === undefined || container.state.transport.kind !== "open" || container.state.connection.kind === "offline")
        return { status: "unavailable", reason: "not-connected" }
      if (operation === "session.remove" && request?.sessionID !== undefined && typeof request.input?.commandID === "string")
        return deleteOutcome(request.sessionID, request.input.commandID)
      return owner.request(operation, request)
    },
    recoveries: () => recoveries,
    inventoryRevision: () => container.state.inventoryRevision ?? 0,
    hasMatchingContract: (scope) =>
      inScope(scope) &&
      transport !== undefined &&
      container.state.transport.kind === "open" &&
      container.state.connection.kind !== "offline" &&
      transport.hasMatchingContract(),
    recovered: (scope, since, signal, dashboard = false) => {
      if (!inScope(scope) || signal?.aborted) return Promise.resolve(false)
      if (recoveries + (dashboard ? container.state.inventoryRevision ?? 0 : 0) !== since) return Promise.resolve(true)
      return new Promise((resolve) => {
        const cancel = () => waiter.settle(false)
        const waiter = { dashboard, settle: (recovered: boolean) => {
          signal?.removeEventListener("abort", cancel)
          recoveryWaiters.delete(waiter)
          resolve(recovered)
        } }
        signal?.addEventListener("abort", cancel, { once: true })
        recoveryWaiters.add(waiter)
      })
    },
  }

  const projectGroups = () => {
    const scope = currentScope()
    return scope === undefined ? undefined : queryClient.getQueryData<CoordinationOverview>(remoteKeys.coordination(scope))?.groups
  }

  const ensureMasters = () => {
    const scope = currentScope()
    if (scope !== undefined && projectGroups() === undefined) void queryClient.fetchQuery(createRemoteQueries(link, queryClient).coordination(scope, true)).catch(() => undefined)
  }

  const externalAllowed = (sessionID: string | undefined, kind: ExternalKind | undefined) => {
    const fallback = container.state.notificationFilter
    const projects = container.state.projectNotificationFilters ?? {}
    if (fallback.scope !== "all" || Object.keys(projects).length > 0) ensureMasters()
    return projectDelivery({ fallback, projects, groups: projectGroups(), sessionID, kind, parentOf: (id) =>
      container.state.sessions.find((row) => row.id === id)?.parentID ??
      (container.state.selectedSessionInfo?.id === id ? container.state.selectedSessionInfo.parentID : undefined) ??
      container.state.team?.tasks.find((task) => task.sessionID === id)?.parentID })
  }

  const signalRecovery = () => {
    recoveries += 1
    for (const waiter of recoveryWaiters) waiter.settle(true)
  }

  const endQueries = (ended: QueryScope | undefined) => {
    for (const waiter of recoveryWaiters) waiter.settle(false)
    if (ended !== undefined) queryClient.removeQueries({ queryKey: remoteKeys.scope(ended) })
  }

  /** Publishes the patch with the next generation, then discards the read resources of the connection it ends. */
  const endScope = (patch: Partial<RemoteStoreState>) => {
    const ended = currentScope()
    foregroundStream = undefined
    clearLifecycleChecks()
    const switching = patch.activeDeviceID !== ended?.deviceID
    if (switching) {
      deletedSessionIDs.clear()
      lifecycleSequences.clear()
      removing.clear()
      archiveIntents.clear()
    }
    sends.forEach((progress) => {
      if (progress.deviceID === ended?.deviceID) {
        progress.cancelRetry?.()
        progress.cancelRetry = undefined
        if (progress.files?.some((file) => file.uri.startsWith("data:"))) progress.uploadsReady = false
      }
    })
    const mutations = (patch.mutations ?? container.state.mutations).filter((mutation) =>
      !(switching && mutation.kind === "remove") && (!sends.has(mutation.id) || sends.get(mutation.id)?.deviceID === patch.activeDeviceID))
    setState({ ...patch, ...(switching ? { closedSessionID: undefined, hiddenSessionIDs: [], deletedSessionIDs: [] } : {}), generation: container.state.generation + 1,
      mutations: [...mutations, ...[...sends.values()].filter((progress) => progress.deviceID === patch.activeDeviceID && !mutations.some((mutation) => mutation.id === progress.mutation.id)).map((progress) => progress.mutation)],
      mutationToasts: (patch.mutationToasts ?? container.state.mutationToasts)?.filter((toast) => !sends.has(toast.id) || sends.get(toast.id)?.deviceID === patch.activeDeviceID) })
    syncInteraction()
    endQueries(ended)
  }

  const invalidateUsage = () => {
    const scope = currentScope()
    if (scope !== undefined) void queryClient.invalidateQueries({ queryKey: remoteKeys.usage(scope) }, { cancelRefetch: false })
  }

  const invalidateReads = () => {
    const scope = currentScope()
    if (scope === undefined) return
    invalidateUsage()
    void queryClient.invalidateQueries({ queryKey: remoteKeys.sessionDefaults(scope) }, { cancelRefetch: false })
    void queryClient.invalidateQueries({ queryKey: remoteKeys.keepAwake(scope) }, { cancelRefetch: false })
    void queryClient.invalidateQueries({ queryKey: remoteKeys.dots(scope) }, { cancelRefetch: false })
  }

  const cacheNotificationTitle = (sessionID: string, title: string) => {
    if (title.length === 0) return
    notificationTitles.delete(sessionID)
    notificationTitles.set(sessionID, title)
    for (const oldest of notificationTitles.keys()) {
      if (notificationTitles.size <= noticeTitleCacheLimit) break
      notificationTitles.delete(oldest)
    }
  }

  const retireNoticeTitle = (sessionID: string) => {
    noticeTitleQueue.delete(sessionID)
    activeNoticeTitleReads.get(sessionID)?.abort()
    activeNoticeTitleReads.delete(sessionID)
  }

  const stopNoticeTitleReads = () => {
    noticeTitleTimer?.cancel()
    noticeTitleTimer = undefined
    noticeTitleQueue.clear()
    for (const controller of activeNoticeTitleReads.values()) controller.abort()
    activeNoticeTitleReads.clear()
  }

  const syncSessionTitle = (sessionID: string, title: string, publish = true): boolean => {
    if (title.length === 0) return false
    if (!delivery.entries().some((entry) => entry.sessionID === sessionID)) {
      notificationTitles.delete(sessionID)
      return false
    }
    cacheNotificationTitle(sessionID, title)
    retireNoticeTitle(sessionID)
    const changed = delivery.updateSessionTitle(sessionID, title)
    if (changed && publish) {
      setState({ notifications: delivery.entries() })
      drainNoticeTitles()
    }
    return changed
  }

  const syncSessionTitles = (rows: readonly { readonly id: string; readonly title: string }[]) => {
    let changed = false
    for (const row of rows) {
      if (syncSessionTitle(row.id, row.title, false)) changed = true
    }
    if (changed) drainNoticeTitles()
  }

  const endAlerts = (retainMachineOffline = false, closeSystemAlerts = true) => {
    delivery.dispose(retainMachineOffline, closeSystemAlerts)
    noticeFault = false
    stopNoticeTitleReads()
    notificationTitles.clear()
    setState({ notifications: delivery.entries(), noticeSync: { ...container.state.noticeSync, status: "idle", total: 0, loaded: 0, hidden: 0, loadingMore: false, message: undefined } })
  }

  const notifySession = (category: NotificationCategory, sessionID: string) => {
    delivery.deliver(category, { sessionID, ...titleOf(sessionID) })
    resolveNoticeTitles()
  }

  const titleOf = (sessionID: string) => {
    const title = notificationSessionTitle(container.state, sessionID) ?? notificationTitles.get(sessionID)
    return title === undefined ? {} : { sessionTitle: title }
  }

  const drainNoticeTitles = () => {
    const owner = transport
    if (owner === undefined || container.state.transport.kind !== "open") return
    const nowAt = monotonicNow()
    let nextAt = Infinity
    for (const [sessionID, pending] of noticeTitleQueue) {
      if (activeNoticeTitleReads.size >= noticeTitleReads) break
      if (pending.until > nowAt) {
        nextAt = Math.min(nextAt, pending.until)
        continue
      }
      noticeTitleQueue.delete(sessionID)
      const controller = new AbortController()
      activeNoticeTitleReads.set(sessionID, controller)
      const settle = (outcome?: RemoteRequestOutcome) => {
        if (!isCurrentConnection(owner) || activeNoticeTitleReads.get(sessionID) !== controller) return
        activeNoticeTitleReads.delete(sessionID)
        const data =
          outcome?.status === "ok" && typeof outcome.value === "object" && outcome.value !== null
            ? Reflect.get(outcome.value, "data")
            : undefined
        const resolved = readSessionInfo(data)
        if (resolved?.id === sessionID) {
          cacheNotificationTitle(sessionID, resolved.title)
          if (delivery.setSessionTitle(sessionID, resolved.title)) setState({ notifications: delivery.entries() })
        } else if (
          outcome?.status === "failed" &&
          ["not_found", "forbidden", "session_not_allowed"].includes(outcome.error.code)
        ) {
          noticeTitleQueue.set(sessionID, { until: Infinity, delay: 0 })
        } else {
          noticeTitleQueue.set(sessionID, {
            until: monotonicNow() + pending.delay,
            delay: Math.min(pending.delay * 2, noticeTitleRetryMaxMs),
          })
        }
        drainNoticeTitles()
      }
      void owner
        .request("session.get", { sessionID, timeoutMs: 5_000, signal: controller.signal })
        .then(settle, () => settle())
    }
    if (activeNoticeTitleReads.size >= noticeTitleReads) nextAt = Infinity
    if (noticeTitleTimer?.at === nextAt) return
    noticeTitleTimer?.cancel()
    noticeTitleTimer = undefined
    if (nextAt === Infinity) return
    const cancel = schedule(() => {
      if (noticeTitleTimer?.cancel !== cancel) return
      noticeTitleTimer = undefined
      drainNoticeTitles()
    }, nextAt - nowAt)
    noticeTitleTimer = { at: nextAt, cancel }
  }

  const resolveNoticeTitles = () => {
    const retained = new Set<string>()
    const unresolved = new Set<string>()
    for (const entry of delivery.entries()) {
      if (entry.sessionID === undefined) continue
      retained.add(entry.sessionID)
      if (entry.sessionTitle === undefined) unresolved.add(entry.sessionID)
    }
    for (const sessionID of notificationTitles.keys()) {
      if (!retained.has(sessionID)) notificationTitles.delete(sessionID)
    }
    for (const sessionID of noticeTitleQueue.keys()) {
      if (!unresolved.has(sessionID)) noticeTitleQueue.delete(sessionID)
    }
    for (const sessionID of activeNoticeTitleReads.keys()) {
      if (!unresolved.has(sessionID)) retireNoticeTitle(sessionID)
    }
    for (const sessionID of unresolved) {
      const title = titleOf(sessionID).sessionTitle
      if (title !== undefined) {
        retireNoticeTitle(sessionID)
        cacheNotificationTitle(sessionID, title)
        delivery.setSessionTitle(sessionID, title)
        continue
      }
      if (!activeNoticeTitleReads.has(sessionID) && !noticeTitleQueue.has(sessionID)) {
        noticeTitleQueue.set(sessionID, { until: 0, delay: noticeTitleRetryBaseMs })
      }
    }
    drainNoticeTitles()
  }

  const publishNotices = (patch: Partial<NoticeSyncState> = {}) => {
    setState({ notifications: delivery.entries(),
      noticeSync: { ...container.state.noticeSync, loaded: delivery.syncedLoaded(), hidden: delivery.syncedHidden(), ...patch } })
  }

  const failNoticeSync = (message: string) => {
    publishNotices({ status: "error", loadingMore: false, message })
    setState({ notice: message })
  }

  const withTitle = (notice: RemoteNotice) => ({ id: notice.id, category: notice.category, at: notice.createdAt, sessionID: notice.sessionID, ...titleOf(notice.sessionID) })

  const isAgentUnavailable = (outcome: RemoteRequestOutcome): boolean =>
    outcome.status === "failed" && outcome.error.code === "agent_unavailable"

  const readNoticePage = (outcome: RemoteRequestOutcome): { readonly page: RemoteNoticePage } | { readonly message: string } | { readonly lost: true } | { readonly offline: true } => {
    if (outcome.status === "unknown" || (outcome.status === "unavailable" && outcome.reason === "not-connected")) return { lost: true }
    if (isAgentUnavailable(outcome)) return { offline: true }
    if (outcome.status !== "ok") return { message: describeOutcome(outcome, "Notifications") }
    const parsed = parseNoticePage(outcome.value)
    return parsed.ok ? { page: parsed.value } : { message: noticeUnreadableMessage }
  }

  const noticeStatus = () => noticeFault ? "error" : "ready"

  const applyNotices = (owner: RemoteTransport, frame: RemoteNoticeFrame, ownerDeviceID: string) => {
    if (frame.type === "notice.present" && ownerDeviceID === container.state.activeDeviceID) {
      delivery.present(frame.items, ownerDeviceID)
      return
    }
    if (!isCurrentConnection(owner)) return
    if (frame.type === "notice.quota") {
      delivery.quota(frame, ownerDeviceID, frame.at)
      resolveNoticeTitles()
      setState({ notifications: delivery.entries() })
      return
    }
    if (frame.type === "notice.unavailable") {
      noticeFault = true
      failNoticeSync(noticeUnavailableMessage)
      return
    }
    if (frame.type === "notice.offline") {
      const deviceID = container.state.activeDeviceID
      if (deviceID === undefined) return
      const episode = offlineEpisode?.deviceID === deviceID ? offlineEpisode : { deviceID, at: frame.at, attempts: 0 }
      offlineEpisode = episode
      holdMachineOffline(deviceID, deviceName(deviceID), true)
      delivery.offline(deviceID, episode.at)
      resolveNoticeTitles()
      setState({ notifications: delivery.entries() })
      watchOfflineWakeups()
      scheduleOfflineProbe()
      return
    }
    if (frame.type === "notice.present") return
    if (frame.type === "notice.cleared") {
      delivery.clearSynced()
      resolveNoticeTitles()
      noticeFault = false
      publishNotices({ total: 0, status: container.state.noticeSync.status === "loading" ? "loading" : "ready", message: undefined })
      return
    }
    const deviceID = container.state.activeDeviceID
    if (frame.type === "notice.removed") delivery.remove(frame.ids)
    else if (deviceID !== undefined) for (const notice of frame.notices) delivery.receive(withTitle(notice), deviceID)
    resolveNoticeTitles()
    publishNotices({ total: frame.total })
  }

  const loadNotices = async (owner: RemoteTransport) => {
    publishNotices({ status: "loading", loadingMore: false, message: undefined })
    const outcome = await owner.request("notice.subscribe")
    if (!isCurrentConnection(owner)) return
    const read = readNoticePage(outcome)
    if ("lost" in read) {
      publishNotices({ status: "idle", loadingMore: false })
      return
    }
    if ("offline" in read) {
      setState(markAgentOffline())
      publishNotices({ status: "idle", loadingMore: false })
      return
    }
    if ("message" in read) {
      resolveNoticeTitles()
      failNoticeSync(read.message)
      return
    }
    noticeFault = read.page.unavailable
    delivery.replaceSynced(read.page.notices.map(withTitle), container.state.activeDeviceID)
    resolveNoticeTitles()
    if (noticeFault) setState({ notice: noticeUnavailableMessage })
    publishNotices({ total: read.page.total, status: noticeStatus(), message: noticeFault ? noticeUnavailableMessage : undefined })
  }

  const loadMoreNotices = async () => {
    const owner = transport
    const before = delivery.oldestSynced()
    if (owner === undefined || before === undefined || container.state.noticeSync.loadingMore || container.state.noticeSync.status === "loading") return
    publishNotices({ loadingMore: true })
    const outcome = await owner.request("notice.list", { input: { before } })
    if (!isCurrentConnection(owner)) return
    const read = readNoticePage(outcome)
    if ("lost" in read) {
      publishNotices({ loadingMore: false })
      return
    }
    if ("offline" in read) {
      setState(markAgentOffline())
      publishNotices({ loadingMore: false })
      return
    }
    if ("message" in read) {
      failNoticeSync(read.message)
      return
    }
    if (delivery.oldestSynced() !== before) {
      publishNotices({ loadingMore: false })
      return
    }
    noticeFault = read.page.unavailable || noticeFault
    delivery.appendSynced(read.page.notices.map(withTitle), container.state.activeDeviceID)
    resolveNoticeTitles()
    publishNotices({
      total: read.page.total,
      loadingMore: false,
      status: noticeStatus(),
      message: noticeFault ? noticeUnavailableMessage : undefined,
    })
  }

  const readNotices = async (operation: "notice.read" | "notice.readAll", input?: { readonly ids: readonly string[] }) => {
    const owner = transport
    if (owner === undefined) return
    const outcome = await owner.request(operation, input === undefined ? {} : { input })
    if (outcome.status !== "ok" && isCurrentConnection(owner)) {
      if (isAgentUnavailable(outcome)) {
        setState(markAgentOffline())
        return
      }
      setState({ notice: describeOutcome(outcome, "Notifications") })
    }
  }

  const reportMachineOffline = () => {
    if (container.state.activeDeviceID !== undefined) offlineDeviceID = container.state.activeDeviceID
  }

  const markAgentOffline = (): Partial<RemoteStoreState> => {
    reportMachineOffline()
    return { connection: { kind: "offline", deviceName: deviceName(container.state.activeDeviceID ?? "device") } }
  }

  /**
   * Ends the stream one connection registered for one session. The unsubscribe goes
   * to that connection: the relay tracks subscriptions per socket and the agent
   * refcounts them, so releasing a session a socket never registered would stop a
   * stream another remote client still wants.
   */
  const isGoalSetting = (mutation: PendingMutation) => mutation.kind === "goal" && mutation.operation === "session.autonomy.set" && typeof mutation.input.goal === "string"
  const ownedSubscriptions = new WeakMap<RemoteTransport, Map<string, string>>()
  const liveStream = (owner: RemoteTransport, sessionID: string, token: number): LiveStream | undefined => {
    const subscriptions = ownedSubscriptions.get(owner)
    const id = subscriptions?.get(sessionID)
    return subscriptions && id ? { owner, subscriptions, sessionID, token, id } : undefined
  }
  const ownsStream = (stream: LiveStream) => isCurrentConnection(stream.owner) && selectionToken === stream.token &&
    container.state.activeSessionID === stream.sessionID && ownedSubscriptions.get(stream.owner) === stream.subscriptions &&
    stream.subscriptions.get(stream.sessionID) === stream.id
  const sameStream = (a: LiveStream, b: LiveStream) => a.subscriptions === b.subscriptions && a.token === b.token && a.id === b.id && a.sessionID === b.sessionID
  const cancelSnapshotWork = () => {
    const snapshot = hydration
    hydration = undefined
    if (snapshot !== undefined) {
      activeListArchiveEpochs.delete(snapshot)
      pruneSessionArchiveEdits()
    }
    snapshot?.controller.abort()
    snapshot?.completion.resolve()
    watermarkRead?.controller.abort()
    watermarkRead = undefined
    historyRead?.abort()
    historyRead = undefined
    newerRead?.abort()
    newerRead = undefined
    jump = undefined
  }
  const historyWindow = (messages: readonly RemoteMessageView[], history: RemoteStoreState["history"]): HistoryWindow => ({
    messages, ...(history?.before === undefined ? {} : { before: history.before }), ...(history?.gap === undefined ? {} : { gap: history.gap.after }) })
  /** Applies the row and window limits. */
  const withinLimits = (view: SessionView, history: RemoteStoreState["history"], held = historyWindow(view.messages, history)): {
    readonly view: SessionView; readonly history: RemoteStoreState["history"]
  } => {
    const window = boundHistory({ ...held, messages: shortenRows(held.messages) }, reader, edges())
    if (window.lost) refreshLostHead()
    if (window.messages === view.messages && window.before === history?.before && window.gap === history?.gap?.after) return { view, history }
    if (window.messages.length < view.messages.length) {
      const rows = window.gap === undefined ? window.messages.length : window.messages.length - 1 - window.messages.findIndex((message) => message.id === window.gap)
      segmentDepth = Math.min(segmentDepth, Math.ceil(rows / historyPageSize))
      const kept = new Set(window.messages.map((message) => message.id))
      historyRows = new Set([...historyRows].filter((id) => kept.has(id)))
      unloaded = capSet(new Set([...unloaded, ...view.messages.flatMap((message) => message.kind === "assistant" && !kept.has(message.id) ? [message.id] : [])].filter((id) => !kept.has(id))), unloadedLimit)
    }
    return {
      view: window.messages === view.messages ? view : { ...view, messages: window.messages },
      history: { status: history?.status ?? "idle", ...(window.before === undefined ? {} : { before: window.before }), ...(history?.error === undefined ? {} : { error: history.error }),
        ...(window.gap === undefined ? {} : { gap: history?.gap?.after === window.gap ? history.gap : { after: window.gap } }) },
    }
  }
  const ownsHeadValidator = (validator?: HeadValidator) => validator !== undefined && validator === headValidator &&
    container.state.activeDeviceID === validator.deviceID && container.state.activeSessionID === validator.sessionID &&
    container.state.view?.sourceEpoch === validator.sourceEpoch && container.state.history?.status !== "loading" &&
    container.state.history?.before === validator.before && validator.limit === historyPageSize
  const beginHydration = (sessionID: string, owns: () => boolean): HydrationWindow => {
    const validator = headValidator?.sessionID === sessionID && ownsHeadValidator(headValidator) ? headValidator : undefined
    const archiveEpoch = sessionArchiveEpoch
    const window: HydrationWindow = { sessionID, startedAt: monotonicNow(), archiveEpoch, validator, owns, controller: new AbortController(), completion: Promise.withResolvers<void>(),
      events: [], bytes: 0, streamed: streamedPartText(container.state.view?.id === sessionID ? container.state.view.messages : []) }
    hydration = window
    activeListArchiveEpochs.set(window, archiveEpoch)
    return window
  }
  const publishHead = (window: HydrationWindow, patch: Partial<RemoteStoreState> & { readonly view: SessionView }, validator: HeadValidator | undefined) => {
    const held = withinLimits(patch.view, patch.history)
    foregroundStream = transport && liveStream(transport, window.sessionID, selectionToken)
    setState({ ...patch, view: held.view, ...(held.history === undefined ? {} : { history: held.history }) },
      held.view === patch.view && held.history?.before === patch.history?.before ? validator : undefined)
    if (hydration === window && window.owns()) latency.recordClient("transcript.load", monotonicNow() - window.startedAt)
  }
  const endHydration = (window: HydrationWindow) => {
    activeListArchiveEpochs.delete(window)
    pruneSessionArchiveEdits()
    if (hydration !== window) return
    hydration = undefined
    readIncomplete()
    if (!window.repair || !window.owns()) {
      window.completion.resolve()
      return
    }
    if (resyncRead?.stream.sessionID === window.sessionID && ownsStream(resyncRead.stream)) {
      resyncRead.again = true
      window.completion.resolve(resyncRead.run)
      return
    }
    window.completion.resolve(resyncSelected())
  }
  let incompleteReadAt = -Infinity
  let incompleteReadScheduled = false
  const readIncomplete = () => {
    const view = container.state.view
    if (!view?.incomplete) return
    setState({ view: { ...view, incomplete: undefined } })
    headValidator = undefined
    if (incompleteReadScheduled) return
    incompleteReadScheduled = true
    schedule(() => {
      incompleteReadScheduled = false
      incompleteReadAt = monotonicNow()
      void resyncSelected()
    }, Math.max(0, incompleteReadAt + 2_000 - monotonicNow()))
  }
  const pageDocument = () => options.document ?? (typeof document === "undefined" ? undefined : document)
  const subscriptionLossRetries = new WeakMap<RemoteTransport, Map<string, number>>()
  let cancelSubscriptionResubscribe: (() => void) | undefined
  const clearSubscriptionResubscribe = () => {
    cancelSubscriptionResubscribe?.()
    cancelSubscriptionResubscribe = undefined
  }
  const nextSubscriptionLossAttempt = (owner: RemoteTransport, sessionID: string) => {
    const counts = subscriptionLossRetries.get(owner) ?? new Map<string, number>()
    const attempt = (counts.get(sessionID) ?? 0) + 1
    counts.set(sessionID, attempt)
    subscriptionLossRetries.set(owner, counts)
    return attempt
  }
  const resetSubscriptionLossRetries = (owner: RemoteTransport | undefined, sessionID?: string) => {
    if (owner === undefined) return
    if (sessionID === undefined) {
      subscriptionLossRetries.delete(owner)
      return
    }
    subscriptionLossRetries.get(owner)?.delete(sessionID)
  }
  const tooFarBehindBackoffMs = (attempt: number) =>
    tooFarBehindBackoffsMs[Math.min(Math.max(0, attempt - 1), tooFarBehindBackoffsMs.length - 1)]!
  const subscriptionID = (outcome: RemoteRequestOutcome) => {
    if (outcome.status !== "ok") return
    const id = typeof outcome.value === "object" && outcome.value !== null ? Reflect.get(outcome.value, "subscription_id") : undefined
    if (typeof id !== "string" || !id) throw new Error("Invalid subscription identity")
    return id
  }
  const registerSubscription = (owner: RemoteTransport, sessionID: string, id: string) => {
    const subscriptions = ownedSubscriptions.get(owner) ?? new Map<string, string>()
    subscriptions.set(sessionID, id)
    ownedSubscriptions.set(owner, subscriptions)
  }
  const releaseSubscription = (owner: RemoteTransport, sessionID: string) => {
    if (subscribedSessionID === sessionID) subscribedSessionID = undefined
    const id = ownedSubscriptions.get(owner)?.get(sessionID)
    if (!id) return
    ownedSubscriptions.get(owner)?.delete(sessionID)
    void owner.request("event.unsubscribe", { sessionID, input: { subscription_id: id } })
  }
  const liveOf = (sessionID: string, status: SessionLive["status"], cause?: LiveCause): SessionLive => ({
    sessionID,
    status,
    verified: container.state.live?.sessionID === sessionID && container.state.live.verified,
    ...(cause === undefined ? {} : { cause }),
  })
  const refusedLive = (sessionID: string, cause: LiveCause) => liveOf(sessionID, sessionRefusals.has(cause.code) ? "unavailable" : "recovering", cause)
  /** A refusal for a Session whose transcript is already shown; an unverified Session states it in the transcript area instead. */
  const refusalNotice = (live: SessionLive): Partial<RemoteStoreState> =>
    !live.verified || live.cause === undefined ? {} : {
      notice: live.status === "unavailable"
        ? `Live updates refused: ${liveCauseText(live.cause)}. The last confirmed history stays visible.`
        : `Live updates paused: ${liveCauseText(live.cause)}. They resume when the machine is back; the last confirmed history stays visible.`,
    }

  /** Live text reaches only the newest reply; an earlier one is settled even where no part of it was closed. */
  const isRunningToolProgress = (view: SessionView, event: unknown) => {
    if (typeof event !== "object" || event === null || Reflect.get(event, "type") !== "session.tool.progress") return false
    const data: unknown = Reflect.get(event, "data")
    const callID: unknown = typeof data === "object" && data !== null ? Reflect.get(data, "callID") : undefined
    const id = ephemeralAssistantID(event)
    return view.messages.some((message) => message.kind === "assistant" && message.id === id &&
      message.parts.some((part) => part.kind === "tool" && part.callID === callID && part.status === "running"))
  }
  const acceptsPartEvent = (view: SessionView, event: unknown, key: string | undefined) => {
    const sessionID = view.id
    const streaming = isEphemeralEvent(event) ? ephemeralAssistantID(event) : undefined
    if (streaming !== undefined && (unloaded.has(streaming) ||
      view.messages.findLast((message) => message.kind === "assistant")?.id !== streaming && view.messages.some((message) => message.id === streaming))) return false
    if (key === undefined || sealed?.sessionID !== sessionID) return true
    if (isEphemeralEvent(event)) return !sealed.parts.has(key) || isRunningToolProgress(view, event)
    const type = typeof event === "object" && event !== null ? Reflect.get(event, "type") : undefined
    if (type === "session.text.ended") capSet(sealed.parts.add(key), sealedPartsLimit)
    if (type === "session.text.started" || type === "session.reasoning.started" || type === "session.tool.input.started") sealed.parts.delete(key)
    return true
  }

  const holdHydrationEvent = (sessionID: string, event: unknown) => {
    if (hydration?.sessionID !== sessionID || hydration.overflow) return
    hydration.bytes += measure(event)
    if (hydration.events.length < RemoteLimits.maxEventBatch && hydration.bytes <= heldEventBytes) hydration.events.push(event)
    else {
      headValidator = undefined
      hydration.events.length = 0
      hydration.overflow = true
      hydration.repair = true
    }
  }

  const discardBatch = () => {
    cancelBatch?.()
    cancelBatch = undefined
    queued = []
    queuedBytes = 0
  }

  const flush = () => {
    cancelBatch?.()
    cancelBatch = undefined
    const items = queued
    queued = []
    queuedBytes = 0
    if (items.length === 0) return
    let view = container.state.view
    let unhandled = container.state.unhandledEvents
    let teamCues = container.state.teamCues
    let todos = container.state.todos
    let refreshTeam = false
    let refreshPending = false
    let refreshShells = false
    let refreshActivity = false
    let readEffective = false
    let history = container.state.history
    let reverted = false
    let unread = false
    const activity = new Map<string, { readonly at: number; readonly ended: boolean }>()
    const renamedTitles = new Map<string, string>()
    const archiveChanges = new Map<string, { readonly archived: boolean; readonly removed?: boolean }>()
    const deletedSessions = new Set<string>()
    const oversizedIDs = new Set<string>()
    batch(() => {
    for (const item of items) {
      const type = typeof item.event === "object" && item.event !== null ? Reflect.get(item.event, "type") : undefined
      if ((type === "session.archived" || type === "session.unarchived") && hydration?.sessionID === item.sessionID) {
        holdHydrationEvent(item.sessionID, item.event)
      }
      if (!view || item.sessionID !== view.id) continue
      const sequence = readEventSequence(item.event)
      const aggregate = readAggregateID(item.event)
      const eventData = typeof item.event === "object" && item.event !== null ? Reflect.get(item.event, "data") : undefined
      const familyGuardrail = (type === "guardrail.asked" || type === "guardrail.replied" || type === "guardrail.cancelled" || type === "guardrail.deferred") &&
        typeof eventData === "object" && eventData !== null && Reflect.get(eventData, "rootSessionID") === view.id
      if (aggregate !== undefined && aggregate !== view.id && !familyGuardrail) continue
      const ownAggregate = aggregate === undefined || aggregate === view.id
      if (sequence.sourceEpoch !== undefined && view.sourceEpoch !== undefined && sequence.sourceEpoch !== view.sourceEpoch) {
        headValidator = undefined
        holdHydrationEvent(item.sessionID, item.event)
        continue
      }
      if (ownAggregate && sequence.seq !== undefined && view.watermark !== undefined && sequence.seq <= view.watermark) continue
      if ((type === "session.archived" || type === "session.unarchived") && !acceptLifecycle(item.sessionID, sequence.seq, true)) continue
      if (ownAggregate && view.sourceEpoch === undefined && sequence.sourceEpoch !== undefined) view = { ...view, sourceEpoch: sequence.sourceEpoch }
      const key = ephemeralPartKey(item.event)
      if (!acceptsPartEvent(view, item.event, key)) continue
      if (activityWatching && ["session.execution.started", "session.execution.succeeded", "session.execution.failed", "session.execution.interrupted",
        "session.step.started", "session.step.ended", "session.step.failed", "session.text.started", "session.reasoning.started", "session.reasoning.ended",
        "session.tool.input.started", "session.tool.called", "session.tool.success", "session.tool.failed"].includes(type)) refreshActivity = true
      if (type === "session.input.promoted") {
        if (!view.messages.some((message) => message.id === Reflect.get(Object(eventData), "inputID"))) unread = true
        const data = typeof item.event === "object" && item.event !== null ? Reflect.get(item.event, "data") : undefined
        const inputID = data && typeof data === "object" ? Reflect.get(data, "inputID") : undefined
        if (typeof inputID === "string" && pendingRead?.sessionID === item.sessionID) pendingRead.promoted.add(inputID)
        if (typeof inputID === "string" && view.messages.some((message) => message.kind === "oversized" && message.id === inputID)) {
          view = { ...view, messages: view.messages.map((message) => message.kind === "oversized" && message.id === inputID ? { ...message, projected: true, state: "loading" } : message) }
          oversizedIDs.add(inputID)
        }
      }
      if (teamWatching && hydration === undefined && container.state.activeSessionID === item.sessionID && subscribedSessionID === item.sessionID &&
        container.state.team?.rootID === item.sessionID) {
        const cue = readTeamCue(item.event)
        if (cue !== undefined && !teamCues.some((entry) => entry.id === cue.id)) {
          teamCues = [...teamCues, cue].slice(-8)
          refreshTeam = true
        }
      }
      const category = notificationCategory(item.event)
      if (category !== undefined) notifySession(category, item.sessionID)
      const at = now()
      const next = applySessionEvent(view, item.event, at)
      if (ownAggregate && sequence.seq !== undefined) historyChanges.note(type, eventData, sequence.seq)
      if (type === "session.input.deleted" && next.messages !== view.messages) {
        const held = reanchorHistory(historyWindow(view.messages, history), next.messages, edges())
        if (held.before !== history?.before || held.gap !== history?.gap?.after)
          history = { status: history?.status ?? "idle", ...(held.before === undefined ? {} : { before: held.before }), ...(held.gap === undefined ? {} : { gap: { after: held.gap } }) }
      }
      if (type === "session.revert.committed" && ownAggregate) reverted = true
      if (next.messages !== view.messages || typeof type === "string" && type.startsWith("session.compaction.")) headValidator = undefined
      if (type === "session.autonomy.updated" && next.autonomy !== view.autonomy &&
        (typeof item.event === "object" && item.event !== null && Reflect.get(item.event, "data")?.effectiveChanged === true || autonomyCategories.some((category) => next.autonomy?.[category] !== view?.autonomy?.[category]) ||
          next.autonomy?.execution !== view.autonomy?.execution ||
          (next.autonomy?.defer === undefined) !== (view.autonomy?.defer === undefined))) readEffective = true
      const ended = type === "session.execution.succeeded" || type === "session.execution.failed" || type === "session.execution.interrupted"
      if (ended) {
        foregroundEnds += 1
        const sent = container.state.justSent?.[item.sessionID]
        if (sent?.origin && (sent.admitted || sent.woken)) forgetJustSent(item.sessionID, sent.id)
      }
      if (type === "session.input.withdrawn" || type === "session.input.deleted") {
        const inputID = eventData && typeof eventData === "object" ? Reflect.get(eventData, "inputID") : undefined
        if (typeof inputID === "string") forgetJustSent(item.sessionID, inputID)
      }
      if (type === "session.input.admitted" || type === "session.input.promoted") {
        const inputID = eventData && typeof eventData === "object" ? Reflect.get(eventData, "inputID") : undefined
        if (type === "session.input.admitted" && typeof inputID === "string") {
          if (pendingRead?.sessionID === item.sessionID) pendingRead.retained.add(inputID)
          if (next.messages.some(message => message.id === inputID && message.kind === "user" && message.state === "pending" && message.delivery === "queue" && message.editRevision === undefined)) {
            if (pendingRead?.sessionID === item.sessionID && pendingRead.token === selectionToken) pendingRead.refreshIDs.add(inputID)
            else refreshPending = true
          }
        }
        if (typeof inputID === "string" && confirmSend(inputID))
          setState({ mutations: container.state.mutations.filter((mutation) => mutation.id !== inputID),
            mutationToasts: container.state.mutationToasts?.filter((toast) => toast.id !== inputID) })
      }
      const structured = eventData && typeof eventData === "object" ? Reflect.get(eventData, "structured") : undefined
      const metadata = eventData && typeof eventData === "object" ? Reflect.get(eventData, "metadata") : undefined
      if (ended || type === "session.tool.success" && structured && typeof structured === "object" && typeof Reflect.get(structured, "shellID") === "string" ||
        type === "session.synthetic" && metadata && typeof metadata === "object" && Reflect.get(metadata, "source") === "shell") refreshShells = true
      if (next.activeAt !== undefined && (next.activeAt !== view.activeAt || ended))
        activity.set(item.sessionID, { at: next.activeAt, ended })
      if (type === "session.renamed" && next.title !== undefined && next.title.length > 0)
        renamedTitles.set(item.sessionID, next.title)
      if (type === "session.archived") {
        const previous = archiveChanges.get(item.sessionID)
        const removed = eventData && typeof eventData === "object" && Reflect.get(eventData, "removed") === true
        archiveChanges.set(item.sessionID, { archived: true, removed: removed || previous?.removed === true })
      }
      if (type === "session.unarchived") archiveChanges.set(item.sessionID, { archived: false, removed: false })
      if (type === "session.deleted") deletedSessions.add(item.sessionID)
      if (type === "session.compaction.ended" || type === "session.compaction.failed") {
        const jobID = eventData && typeof eventData === "object" ? Reflect.get(eventData, "jobID") : undefined
        const failure = eventData && typeof eventData === "object" ? Reflect.get(eventData, "error") : undefined
        const failureMessage = failure && typeof failure === "object" ? Reflect.get(failure, "message") : undefined
        if (typeof jobID === "string" && compactionWaiters.has(jobID))
          settleCompaction(jobID, type === "session.compaction.ended" ? "completed" : "failed", typeof failureMessage === "string" ? failureMessage : undefined)
      }
      unhandled += next.unhandledEvents - view.unhandledEvents
      view = !ownAggregate || sequence.seq === undefined ? next : { ...next, watermark: sequence.seq }
      if (compactionRead?.token === selectionToken && typeof type === "string" && type.startsWith("session.compaction.") &&
        (type === "session.compaction.admitted" || type === "session.compaction.started" || type === "session.compaction.ended" || type === "session.compaction.failed"))
        compactionRead.live.push({ event: item.event, at })
      const eventTodoList = eventTodos(item.event, item.sessionID)
      if (eventTodoList !== undefined) {
        todos = reuseTodos(todos, eventTodoList)
        if (todoRead?.sessionID === item.sessionID) todoRead.live = todos
      }
      if (type === "permission.asked" || type === "permission.replied" || type === "permission.cancelled" ||
        type === "guardrail.asked" || type === "guardrail.replied" || type === "guardrail.cancelled" ||
        type === "form.created" || type === "form.assessed" || type === "form.replied" || type === "form.cancelled" || type === "form.timed_out" ||
        type === "permission.deferred" || type === "guardrail.deferred" || type === "form.deferred") {
        for (const read of requestReads) {
          if (read.sessionID === item.sessionID) read.live.push({ event: item.event, at })
        }
      }
      if (key !== undefined || type === "session.retry.scheduled") holdHydrationEvent(item.sessionID, item.event)
    }
    let listed: Partial<RemoteStoreState> = {}
    if (activity.size > 0 || renamedTitles.size > 0 || archiveChanges.size > 0 || deletedSessions.size > 0) {
      for (const [sessionID, change] of archiveChanges) recordSessionArchiveEdit(sessionID, change.archived, change.removed)
      const update = <T extends SessionInfoView>(row: T): T => {
        const terminal = activity.get(row.id)
        const renamed = renamedTitles.get(row.id)
        const archived = archiveChanges.get(row.id)
        if (terminal === undefined && renamed === undefined && archived === undefined) return row
        const merged = {
          ...row,
          ...(renamed === undefined ? {} : { title: renamed }),
          ...(terminal === undefined ? {} : {
            activeAt: terminal.at,
            ...(container.state.sessionStatus === undefined ? terminal.ended ? { running: false } : {} : { running: container.state.sessionStatus.running.has(row.id) }),
          }),
        }
        return archived === undefined ? merged : applySessionArchiveRow(merged, archived.archived, archived.removed)
      }
      sessionPages = sessionPages.map((page) => ({ ...page, rows: page.rows.filter((row) => !deletedSessions.has(row.id)).map(update) }))
      if (openRootInfo && deletedSessions.has(openRootInfo.id)) {
        openRootInfo = undefined
        cancelOpenRootReconcile()
      }
      if (openRootInfo) openRootInfo = update(openRootInfo)
      const nextSessions = sessionPages.length > 0
        ? withOpenRoot(sortSessions(sessionPages.flatMap((page) => page.rows)))
        : container.state.sessions.filter((row) => !deletedSessions.has(row.id)).map(update)
      const nextCarousel = container.state.carouselSessions
        ?.filter((row) => !deletedSessions.has(row.id) && archiveChanges.get(row.id)?.archived !== true)
        .map(update)
      listed = {
        sessions: nextSessions,
        ...(deletedSessions.size > 0 ? { advertised: nextSessions.map((row) => row.id) } : {}),
        ...(nextCarousel === undefined ? {} : { carouselSessions: sortSessions(nextCarousel) }),
      }
    }
    for (const [sessionID, title] of renamedTitles) syncSessionTitle(sessionID, title, false)
    if (renamedTitles.size > 0 && !deletedSessions.size) drainNoticeTitles()
    const publishedView = view && container.state.sessionStatus?.running.has(view.id) ? reconcileSessionStatus(view, container.state.sessionStatus,
      container.state.selectedSessionInfo?.id === view.id ? container.state.selectedSessionInfo.parentID : undefined) : view
    if (reverted) reader = undefined
    const held = publishedView === undefined || publishedView.messages === container.state.view?.messages ? { view: publishedView, history }
      : withinLimits(publishedView, history)
    if (held.view?.messages !== container.state.view?.messages) headValidator = undefined
    const selectedChange = view === undefined ? undefined : archiveChanges.get(view.id)
    const nextSelected = container.state.selectedSessionInfo && deletedSessions.has(container.state.selectedSessionInfo.id)
      ? undefined
      : view !== undefined && container.state.selectedSessionInfo?.id === view.id
        ? (() => {
            const base = {
              ...container.state.selectedSessionInfo,
              title: view.title ?? container.state.selectedSessionInfo.title,
              agent: view.agent ?? container.state.selectedSessionInfo.agent,
              model: view.autoModel ? undefined : view.model ?? container.state.selectedSessionInfo.model,
              modelLabel: view.autoModel ? undefined : modelLabel(view.model ?? container.state.selectedSessionInfo.model) ?? container.state.selectedSessionInfo.modelLabel,
            }
            return selectedChange === undefined ? base : applySessionArchiveRow(base, selectedChange.archived, selectedChange.removed)
          })()
        : container.state.selectedSessionInfo
    container.setState((previous) => ({
      ...previous,
      ...listed,
      todos,
      view: held.view,
      history: held.history,
      selectedSessionInfo: nextSelected,
      unhandledEvents: unhandled,
      notifications: delivery.entries(),
      teamCues,
    }))
    })
    if (deletedSessions.size > 0) {
      for (const sessionID of deletedSessions) retireRemovedSession(sessionID)
      return
    }
    releaseStops()
    readIncomplete()
    if (reverted || unread) void resyncSelected()
    if (archiveChanges.size > 0) invalidateSessionInventoryQueries()
    if (view) {
      if (refreshPending && transport && view.id === container.state.activeSessionID) void loadPendingInputs(transport, view.id, selectionToken)
      reconcileGoalDraft(view.id, view.autonomy?.goalRequest)
      if (placementReady(view.id)) resumeSends()
    }
    if (items.some((item) => {
      if (item.sessionID !== container.state.activeSessionID || typeof item.event !== "object" || item.event === null) return false
      const type = Reflect.get(item.event, "type")
      if (type === "session.step.ended" || type === "session.compaction.ended") return true
      const cue = readTeamCue(item.event)
      return cue?.kind === "reported" && cue.outcome === "completed"
    })) scheduleCapturedRefresh()
    const accountingChanged = items.some((item) => typeof item.event === "object" && item.event !== null && ["session.input.promoted", "session.usage.updated", "session.step.failed", "session.task.updated", "session.compaction.ended", "session.compaction.failed", "session.execution.succeeded", "session.execution.failed", "session.execution.interrupted"].includes(String(Reflect.get(item.event, "type"))))
    if (transport !== undefined && container.state.activeSessionID !== undefined && items.some((item) => item.sessionID === container.state.activeSessionID &&
      typeof item.event === "object" && item.event !== null && Reflect.get(item.event, "type") === "session.usage.updated"))
      readSessionUsageTotal(transport, container.state.activeSessionID, selectionToken)
    if (accountingChanged && !refreshTeam && teamWatching && transport && container.state.team?.status === "ready")
      void loadTeamEconomics(transport, selectionToken, container.state.team.rootID, container.state.team.tasks.map((task) => task.sessionID), "accounting")
    if (transport !== undefined && container.state.activeSessionID !== undefined && (readEffective || items.some((item) => item.sessionID === container.state.activeSessionID && isSessionStateNotice(item.event))))
      void refreshAutonomy(transport, container.state.activeSessionID, selectionToken)
    if (transport !== undefined && container.state.activeSessionID !== undefined && items.some((item) => item.sessionID === container.state.activeSessionID && changesReviewItems(item.event)))
      void loadReview(transport, container.state.activeSessionID, selectionToken)
    oversizedIDs.forEach((id) => {
      oversizedReads.get(id)?.abort()
      oversizedReads.delete(id)
      void loadOversizedMessage(id)
    })
    if (refreshTeam && container.state.team?.status !== "unsupported" && container.state.team !== undefined && transport !== undefined)
      void loadTeam(transport, selectionToken, container.state.team.rootID, undefined, "all")
    if (refreshShells && teamWatching && container.state.team?.shellStatus !== "unsupported" && container.state.team !== undefined && transport !== undefined)
      void loadTeamShells(transport, selectionToken, container.state.team.rootID)
    if (refreshActivity && transport && container.state.team) void loadFamilyActivity(transport, container.state.team.rootID)
  }

  const queueEvent = (sessionID: string, event: unknown) => {
    if (sessionID !== container.state.view?.id) {
      const type = typeof event === "object" && event !== null ? Reflect.get(event, "type") : undefined
      if ((type === "session.archived" || type === "session.unarchived") && hydration?.sessionID === sessionID) {
        holdHydrationEvent(sessionID, event)
      }
      return
    }
    queuedBytes += measure(event)
    const previous = queued.at(-1)
    if (previous?.sessionID === sessionID) {
      const next = textDelta(event)
      const prior = next && textDelta(previous.event)
      if (next && prior && prior.type === next.type && prior.id === next.id &&
        prior.ordinal === next.ordinal && prior.epoch === next.epoch &&
        next.offset === (prior.offset === undefined ? undefined : prior.offset + prior.delta.length) &&
        prior.delta.length + next.delta.length <= 65_536) {
        previous.event = { ...prior.event, data: { ...prior.data, delta: prior.delta + next.delta } }
        if (queuedBytes >= queuedEventBytes) flush()
        return
      }
    }
    queued.push({ sessionID, event })
    // Background tabs can suspend the timer. Drain in wire order at the frame limit.
    if (queued.length >= RemoteLimits.maxEventBatch || queuedBytes >= queuedEventBytes) return flush()
    if (cancelBatch === undefined) {
      const drain = () => { if (cancelBatch === cancel) flush() }
      const frame = options.batchMs === undefined && !pageDocument()?.hidden && browser?.cancelAnimationFrame
        ? browser.requestAnimationFrame?.(drain) : undefined
      const stop = schedule(drain, options.batchMs ?? defaultBatchMs)
      const cancel = () => {
        stop()
        if (frame !== undefined) browser?.cancelAnimationFrame?.(frame)
      }
      cancelBatch = cancel
    }
  }

  const loadFamilyActivity = async (owner: RemoteTransport, rootID: string) => {
    if (cancelFamilyRefresh || !activityWatching || !teamWatching || !isCurrentConnection(owner) || container.state.transport.kind !== "open" || container.state.team?.rootID !== rootID ||
      container.state.team.status !== "ready" || container.state.familyActivity?.status === "unsupported" || pageDocument()?.hidden === true) return
    if (familyRead) {
      familyRead.again = true
      return
    }
    const read = { controller: new AbortController(), again: false }
    familyRead = read
    const signal = AbortSignal.any([selectionReads.signal, read.controller.signal])
    const sessionIDs = container.state.team.tasks.filter((task) => task.parentID === rootID)
      .toSorted((a, b) => a.sessionID.localeCompare(b.sessionID))
      .toSorted((a, b) => Number(b.sessionID === container.state.activeSessionID) - Number(a.sessionID === container.state.activeSessionID))
      .slice(0, RemoteLimits.maxFamilyMembers - 1).map((task) => task.sessionID)
    const outcome = await owner.request("session.family.activity", { sessionID: rootID, input: { sessionIDs }, signal, timeoutMs: 5_000 })
    if (familyRead !== read) return
    familyRead = undefined
    if (signal.aborted || !activityWatching || !isCurrentConnection(owner) || container.state.transport.kind !== "open" || container.state.team?.rootID !== rootID ||
      pageDocument()?.hidden === true) return
    if (outcome.status === "failed" && outcome.error.code === "unknown_operation") {
      setState({ familyActivity: { rootID, status: "unsupported", members: [] } })
      return
    }
    const data = outcome.status === "ok" && typeof outcome.value === "object" && outcome.value !== null ? Reflect.get(outcome.value, "data") : undefined
    const expected = [rootID, ...sessionIDs]
    const valid = Array.isArray(data) && data.length === expected.length && data.every((member, index) => {
      if (typeof member !== "object" || member === null || Reflect.get(member, "sessionID") !== expected[index] || typeof Reflect.get(member, "executing") !== "boolean") return false
      const activity = Reflect.get(member, "activity")
      const text = typeof activity === "object" && activity !== null ? Reflect.get(activity, "text") : undefined
      return activity === undefined || typeof activity === "object" && activity !== null &&
        ["tool", "thinking", "replying"].includes(Reflect.get(activity, "kind")) &&
        ["research", "qa", "meeting", "developer", "hold"].includes(Reflect.get(activity, "room")) &&
        typeof text === "string" && Array.from(text).length <= 80
    })
    if (!valid) {
      cancelFamilyRefresh = schedule(() => {
        cancelFamilyRefresh = undefined
        void loadFamilyActivity(owner, rootID)
      }, 3_000)
      setState({ familyActivity: { rootID, status: "error", members: container.state.familyActivity?.rootID === rootID ? container.state.familyActivity.members : [] } })
      return
    }
    const roster = container.state.team.tasks
    const members = (data as readonly RemoteFamilyActivity[]).filter((member) => member.sessionID === rootID || roster.some((task) => task.sessionID === member.sessionID && task.parentID === rootID))
    setState({ familyActivity: { rootID, status: "ready", members } })
    if (read.again && !signal.aborted) void loadFamilyActivity(owner, rootID)
  }

  const officeVisibility = () => {
    stopFamilyActivity()
    const page = pageDocument()
    if (activityWatching && page !== undefined && !page.hidden && transport !== undefined && container.state.team?.status === "ready")
      void loadFamilyActivity(transport, container.state.team.rootID)
  }

  const applyTeamReply = (team: TeamView, task: TeamTaskView) => {
    const current = team.tasks.find((item) => item.sessionID === task.sessionID)
    if (!current || current.revision > task.revision) return
    setState({ team: { ...team, tasks: team.tasks.map((item) => item === current ? { ...item, ...task, question: task.question } : item) } })
  }

  const loadTeam = async (owner: RemoteTransport, token: number, rootID: string, cursor?: string, refresh?: TeamRefresh) => {
    if (!teamWatching || refresh === "office" && !activityWatching) return
    const watchToken = teamWatchToken
    if (teamRead !== undefined) {
      if (cursor === undefined && (refresh || teamRead.owner !== owner || teamRead.token !== token ||
        teamRead.rootID !== rootID || teamRead.watchToken !== watchToken)) pendingTeamRead = { owner, token, rootID, watchToken, refresh: pendingTeamRead?.refresh === "all" ? "all" : refresh }
      return
    }
    if (token !== selectionToken || !isCurrentConnection(owner) || container.state.team?.rootID !== rootID || container.state.transport.kind !== "open") return
    const read = { owner, token, rootID, watchToken, controller: new AbortController() }
    if (cursor === undefined) interruptedTeamRefresh = undefined
    const startingTasks = container.state.team.tasks
    teamRead = read
    setState({ team: { ...container.state.team, rootID, status: cursor === undefined && !(refresh && container.state.team.status === "ready") ? "loading" : container.state.team.status,
      pageLoading: cursor !== undefined, refreshing: refresh !== undefined && cursor === undefined } })
    const outcome = await owner.request("session.subagent.list", { sessionID: rootID, signal: read.controller.signal,
      ...(cursor === undefined ? {} : { input: { cursor } }) })
    if (teamRead !== read) return
    teamRead = undefined
    const currentTeam = container.state.team
    if (teamWatching && watchToken === teamWatchToken && token === selectionToken && isCurrentConnection(owner) &&
      currentTeam?.rootID === rootID && container.state.transport.kind === "open") {
      if (refresh && currentTeam.status === "ready" && outcome.status !== "ok") {
        setState({ team: { ...currentTeam, pageLoading: false, refreshing: false } })
        void loadTeamEconomics(owner, token, rootID, currentTeam.tasks.map((task) => task.sessionID), "accounting")
      } else if (outcome.status !== "ok") {
        const status = outcome.status === "failed" && outcome.error.code === "unknown_operation" ? "unsupported" : "error"
        setState({ team: { ...currentTeam, status, pageLoading: false, refreshing: false } })
      } else {
        const value = outcome.value
        const page = typeof value === "object" && value !== null ? Reflect.get(value, "data") : undefined
        const data = typeof page === "object" && page !== null ? Reflect.get(page, "data") : undefined
        const summary = typeof page === "object" && page !== null ? Reflect.get(page, "summary") : undefined
        const cursors = typeof page === "object" && page !== null ? Reflect.get(page, "cursor") : undefined
        if (!Array.isArray(data) || typeof cursors !== "object" || cursors === null) {
          setState({ team: { ...currentTeam, status: "error", pageLoading: false, refreshing: false } })
        } else {
          const rows = data.flatMap((item: unknown) => {
            const task = readTeamTask(item)
            return task?.parentID === rootID && !hiddenSession(task.sessionID) ? [task] : []
          })
          const next = Reflect.get(cursors, "next")
          const total = typeof summary === "object" && summary !== null ? Reflect.get(summary, "total") : undefined
          const active = typeof summary === "object" && summary !== null ? Reflect.get(summary, "active") : undefined
          const tasks = cursor === undefined ? rows : [...currentTeam.tasks.filter((item) => !rows.some((row) => row.sessionID === item.sessionID)), ...rows]
          setState({ team: { ...currentTeam, rootID, status: "ready", tasks: tasks.map((item) => {
            const latest = currentTeam.tasks.find((old) => old.sessionID === item.sessionID)
            if (latest && latest.revision > item.revision && latest.revision !== startingTasks.find((old) => old.sessionID === item.sessionID)?.revision) return latest
            return { ...item, ...retainedEconomics(latest) }
          }),
            total: typeof total === "number" && Number.isSafeInteger(total) && total >= 0 ? total : undefined,
            activeTotal: typeof active === "number" && Number.isSafeInteger(active) && active >= 0 ? active : undefined,
            next: typeof next === "string" && next.length > 0 ? next : undefined, pageLoading: false, refreshing: false } })
          if (activityWatching && container.state.familyActivity?.status !== "unsupported") void loadFamilyActivity(owner, rootID)
          void loadTeamEconomics(owner, token, rootID, tasks.map((task) => task.sessionID), "accounting")
          if (refresh !== "office" && (currentTeam.shellStatus === "loading" || refresh === "all")) void loadTeamShells(owner, token, rootID, refresh === "all")
          if (refresh === "all" && currentTeam.sideChatStatus === "ready") void loadSideChats(owner, token, rootID)
        }
      }
    }
    const pending = pendingTeamRead
    pendingTeamRead = undefined
    if (teamWatching && pending !== undefined && teamRead === undefined && pending.watchToken === teamWatchToken && pending.token === selectionToken &&
      isCurrentConnection(pending.owner) && container.state.transport.kind === "open" && container.state.team?.rootID === pending.rootID && container.state.team.status !== "unsupported")
      void loadTeam(pending.owner, pending.token, pending.rootID, undefined, pending.refresh)
  }

  let economicsReads = 0
  const loadTeamEconomics = async (owner: RemoteTransport, token: number, rootID: string, sessionIDs: readonly string[], read: "diagnostics" | "accounting" | "both") => {
    if (read === "accounting") return readTeamTaskCosts(owner, token, rootID, sessionIDs)
    economicsReads += 1
    if (container.state.team?.rootID === rootID) setState({ team: { ...container.state.team, economicsLoading: true } })
    try {
      await Promise.all([
        readTeamEconomicsRows(owner, token, rootID, sessionIDs),
        ...(read === "diagnostics" ? [] : [readTeamTaskCosts(owner, token, rootID, sessionIDs)]),
      ])
    } finally {
      economicsReads -= 1
      if (economicsReads === 0 && container.state.team?.economicsLoading === true) setState({ team: { ...container.state.team, economicsLoading: false } })
    }
  }

  /**
   * One task-cost read per family at a time. Requests that arrive while it runs, or inside the
   * interval after it settled, share one trailing rerun that covers every loaded task.
   */
  const taskCostIntervalMs = 5_000
  let taskCosts: { readonly owner: RemoteTransport; readonly rootID: string; readonly token: number; readonly ids: Set<string>
    running?: Promise<void>; queued: boolean; cancel?: () => void; settledAt: number } | undefined
  const resetTaskCosts = () => {
    taskCosts?.cancel?.()
    taskCosts = undefined
  }

  const readTeamTaskCosts = (owner: RemoteTransport, token: number, rootID: string, sessionIDs: readonly string[]): Promise<void> => {
    if (container.state.team?.accountingUnsupported) return Promise.resolve()
    if (taskCosts?.owner !== owner || taskCosts.rootID !== rootID || taskCosts.token !== token) {
      taskCosts?.cancel?.()
      taskCosts = { owner, rootID, token, ids: new Set(), queued: false, settledAt: -Infinity }
    }
    const state = taskCosts
    sessionIDs.forEach((id) => state.ids.add(id))
    if (state.running) {
      state.queued = true
      return state.running
    }
    if (state.cancel) return Promise.resolve()
    const wait = Math.max(0, taskCostIntervalMs - (monotonicNow() - state.settledAt))
    if (wait > 0) {
      state.cancel = schedule(() => {
        state.cancel = undefined
        if (taskCosts === state) void startTaskCostRead(state)
      }, wait)
      return Promise.resolve()
    }
    return startTaskCostRead(state)
  }

  const startTaskCostRead = (state: NonNullable<typeof taskCosts>) => {
    state.queued = false
    const ids = [...new Set([...state.ids, ...(container.state.team?.rootID === state.rootID ? container.state.team.tasks.map((task) => task.sessionID) : [])])]
    state.ids.clear()
    const running = readTaskCostPages(state, ids).finally(() => {
      if (taskCosts !== state) return
      state.running = undefined
      state.settledAt = monotonicNow()
      if (state.queued) void readTeamTaskCosts(state.owner, state.token, state.rootID, [])
    })
    state.running = running
    return running
  }

  const readTaskCostPages = async (state: NonNullable<typeof taskCosts>, sessionIDs: readonly string[]) => {
    const { owner, rootID, token } = state
    const current = () => taskCosts === state && teamWatching && token === selectionToken && isCurrentConnection(owner) && container.state.team?.rootID === rootID
    for (let offset = 0; offset < sessionIDs.length; offset += 100) {
      if (!current()) return
      const ids = sessionIDs.slice(offset, offset + 100)
      const outcome = await owner.request("session.taskCosts", { sessionID: rootID, input: { sessionIDs: ids }, timeoutMs: 30_000 })
      if (!current() || !container.state.team) return
      if (outcome.status === "failed" && outcome.error.code === "unknown_operation") {
        setState({ team: { ...container.state.team, accountingUnsupported: true } })
        return
      }
      const data = outcome.status === "ok" && typeof outcome.value === "object" && outcome.value !== null ? readTaskCosts(Reflect.get(outcome.value, "data")) : undefined
      if (!data) {
        const unread = new Set(sessionIDs.slice(offset))
        setState({ team: { ...container.state.team, tasks: container.state.team.tasks.map((task) => unread.has(task.sessionID) ? { ...task, accountingUnavailable: true } : task) } })
        return
      }
      const tasks = new Map(data.tasks.filter((task) => ids.includes(task.sessionID)).map((task) => [task.sessionID, task]))
      setState({ team: { ...container.state.team, tasks: container.state.team.tasks.map((task) => ids.includes(task.sessionID) ? { ...task, accounting: tasks.get(task.sessionID), accountingUnavailable: !tasks.has(task.sessionID) } : task) } })
    }
  }

  /** The open Session's own usage total: one read at a time; usage changes inside the interval share one trailing reread. */
  let sessionUsageRead: { readonly owner: RemoteTransport; readonly sessionID: string; readonly token: number
    running: boolean; queued: boolean; cancel?: () => void; settledAt: number } | undefined
  const sessionUsageUnsupported = new WeakSet<RemoteTransport>()
  const resetSessionUsage = () => {
    sessionUsageRead?.cancel?.()
    sessionUsageRead = undefined
    const usage = container.state.sessionUsage
    if (usage?.recovering) setState({ sessionUsage: { ...usage, recovering: undefined } })
  }

  const readSessionUsageTotal = (owner: RemoteTransport, sessionID: string, token: number) => {
    if (sessionUsageUnsupported.has(owner)) return
    if (sessionUsageRead?.owner !== owner || sessionUsageRead.sessionID !== sessionID || sessionUsageRead.token !== token) {
      resetSessionUsage()
      sessionUsageRead = { owner, sessionID, token, running: false, queued: false, settledAt: -Infinity }
    }
    const state = sessionUsageRead
    if (state.running) {
      state.queued = true
      return
    }
    if (state.cancel) return
    const wait = Math.max(0, taskCostIntervalMs - (monotonicNow() - state.settledAt))
    if (wait > 0) {
      state.cancel = schedule(() => {
        state.cancel = undefined
        if (sessionUsageRead !== state) return
        if (!isCurrentConnection(owner) || owner.status().kind !== "open" || token !== selectionToken || container.state.activeSessionID !== sessionID) return resetSessionUsage()
        void startSessionUsageRead(state)
      }, wait)
      return
    }
    void startSessionUsageRead(state)
  }

  const startSessionUsageRead = async (state: NonNullable<typeof sessionUsageRead>) => {
    state.running = true
    state.queued = false
    const outcome = await state.owner.request("session.usageReport", { sessionID: state.sessionID, signal: selectionReads.signal, input: { group: "model", scope: "session", limit: 1 }, timeoutMs: 30_000 })
    if (sessionUsageRead !== state) return
    const initial = state.settledAt === -Infinity
    state.running = false
    state.settledAt = monotonicNow()
    if (state.token !== selectionToken || container.state.activeSessionID !== state.sessionID || !isCurrentConnection(state.owner)) return
    if (outcome.status === "failed" && outcome.error.code === "unknown_operation") {
      sessionUsageUnsupported.add(state.owner)
      setState({ sessionUsage: undefined })
      return
    }
    const result: SessionUsageReadResult =
      outcome.status === "ok"
        ? readSessionUsageResult(outcome.value)
        : outcome.status === "unavailable"
          ? { status: "invalid", failure: { code: outcome.reason, message: "Session usage is unavailable on this connection." } }
          : { status: "invalid", failure: { code: outcome.error.code, message: outcome.error.message } }
    const previous = container.state.sessionUsage?.sessionID === state.sessionID ? container.state.sessionUsage.total : undefined
    const recovering = initial && !previous && outcome.status === "failed" && outcome.error.code === "service_unavailable"
    setState({
      sessionUsage:
        result.status === "ok"
          ? { sessionID: state.sessionID, total: result.total }
          : { sessionID: state.sessionID, ...(previous ? { total: previous } : {}), unavailable: true, failure: result.failure, ...(recovering ? { recovering: true } : {}) },
    })
    if (sessionUsageRead === state && (state.queued || recovering)) readSessionUsageTotal(state.owner, state.sessionID, state.token)
  }

  const readTeamEconomicsRows = async (owner: RemoteTransport, token: number, rootID: string, sessionIDs: readonly string[]) => {
    const outcome = await owner.request("session.team.economics", { sessionID: rootID, input: { sessionIDs }, timeoutMs: 5_000 })
    if (!teamWatching || token !== selectionToken || !isCurrentConnection(owner) || container.state.team?.rootID !== rootID) return
    if (outcome.status !== "ok") {
      if (outcome.status === "unknown" || outcome.status === "failed" && outcome.error.code === "unknown_operation") setState({ team: { ...container.state.team, economicsUnsupported: true } })
      return
    }
    const data = typeof outcome.value === "object" && outcome.value !== null ? Reflect.get(outcome.value, "data") : undefined
    if (!Array.isArray(data)) return
    const rows = new Map(data.flatMap((item: unknown) => {
      const economy = readTeamEconomics(item)
      return economy && sessionIDs.includes(economy.sessionID) ? [[economy.sessionID, economy] as const] : []
    }))
    setState({ team: { ...container.state.team, tasks: container.state.team.tasks.map((task) => ({ ...task, ...rows.get(task.sessionID) })) } })
  }

  const loadTeamShells = (owner: RemoteTransport, token: number, rootID: string, refresh = true) => {
    if (!teamWatching || token !== selectionToken || !isCurrentConnection(owner) || container.state.transport.kind !== "open" ||
      container.state.team?.rootID !== rootID || container.state.team.shellStatus === "unsupported") return Promise.resolve()
    if (teamShellRead?.owner === owner && teamShellRead.token === token && teamShellRead.rootID === rootID) {
      if (refresh) teamShellRead.again = true
      return teamShellRead.run
    }
    const read = { owner, token, rootID, controller: new AbortController(), again: false, run: Promise.resolve() }
    const signal = AbortSignal.any([selectionReads.signal, read.controller.signal])
    teamShellRead = read
    read.run = owner.request("session.team.shell.list", { sessionID: rootID, signal, timeoutMs: 5_000 }).then((outcome) => {
      if (teamShellRead !== read || signal.aborted || !teamWatching || token !== selectionToken || !isCurrentConnection(owner) || container.state.transport.kind !== "open" || container.state.team?.rootID !== rootID) return
      const result = outcome.status === "ok" && typeof outcome.value === "object" && outcome.value !== null ? outcome.value : undefined
      const data = result && Reflect.get(result, "data")
      const team = container.state.team
      if (!Array.isArray(data)) {
        setState({ team: { ...team, shellStatus: outcome.status === "failed" && outcome.error.code === "unknown_operation" ? "unsupported" : "error" } })
        return
      }
      const shells = data.flatMap((item: unknown) => {
        const shell = readTeamShell(item)
        const machineID = container.state.activeDeviceID
        return shell && !hiddenSession(shell.ownerID) ? [{ ...shell, ...(machineID ? { machineID, machineName: deviceName(machineID) } : {}) }] : []
      })
      setState({ team: { ...team, shells, shellTruncated: shells.length < data.length || result !== undefined && Reflect.get(result, "truncated") === true, shellRunningTruncated: shells.length < data.length || result !== undefined && (Reflect.get(result, "running_truncated") ?? Reflect.get(result, "truncated")) === true, shellStatus: "ready" } })
    }).finally(() => {
      if (teamShellRead !== read) return
      teamShellRead = undefined
      if (read.again && !signal.aborted) void loadTeamShells(owner, token, rootID)
    })
    return read.run
  }

  const loadSideChats = async (owner: RemoteTransport, token: number, rootID: string, cursor?: string) => {
    const outcome = await owner.request("session.side-chat.list", { sessionID: rootID, ...(cursor === undefined ? {} : { input: { cursor } }), timeoutMs: 5_000 })
    if (!teamWatching || token !== selectionToken || !isCurrentConnection(owner) || container.state.team?.rootID !== rootID) return
    const value = outcome.status === "ok" && typeof outcome.value === "object" && outcome.value !== null ? outcome.value : undefined
    const data = value === undefined ? undefined : Reflect.get(value, "data")
    const page = value === undefined ? undefined : Reflect.get(value, "cursor")
    const next = typeof page === "object" && page !== null ? Reflect.get(page, "next") : undefined
    const chats = Array.isArray(data) ? data.flatMap((item: unknown) => {
      const chat = readTeamSideChat(item)
      return chat && !hiddenSession(chat.id) ? [chat] : []
    }) : undefined
    setState({ team: { ...container.state.team, sideChatStatus: outcome.status === "failed" && outcome.error.code === "unknown_operation" || outcome.status === "unknown" ? "unsupported" : chats === undefined ? "error" : "ready",
      sideChats: chats === undefined ? container.state.team.sideChats : cursor === undefined ? chats : [...container.state.team.sideChats.filter((old) => !chats.some((item) => item.id === old.id)), ...chats],
      sideChatLoading: false, sideChatNext: typeof next === "string" && next.length > 0 ? next : undefined } })
  }

  /**
   * A signed-in browser with no usable device is not signed out: the account is
   * known, and only the relay side is missing a machine to connect to.
   */
  const deviceConnection = (devices: number): RemoteConnectionState =>
    devices === 0 ? { kind: "no-device-enrolled" } : { kind: "no-device-selected" }

  const connectionFor = (owner: RemoteTransport | undefined, status: RemoteTransportStatus, deviceID: string | undefined): RemoteConnectionState => {
    if (status.kind === "open") {
      return owner !== undefined && answeredBy === owner
        ? { kind: "connected", deviceName: deviceID ? deviceName(deviceID) : "device" }
        : { kind: "connecting" }
    }
    if (status.kind === "connecting" || status.kind === "reconnecting") return { kind: "connecting" }
    if (status.kind === "closed") {
      if (!status.retryable && (status.code === 4401 || status.code === 4403)) return { kind: "signed-out" }
      return { kind: "error", message: relayCloseText(status.reason) }
    }
    return deviceConnection(container.state.devices.length)
  }

  /**
   * A replaced connection keeps delivering frames and statuses while its socket
   * finishes closing, so every callback it registered is fenced on being the
   * store's current connection before it may write state.
   */
  const isCurrentConnection = (owner: RemoteTransport) => transport === owner

  const cancelUpload = (reason = "Attachment upload cancelled. Files were not sent.", userCancelled = false) => {
    const current = activeUpload
    if (!current) return
    current.cancelledByUser = userCancelled
    current.controller.abort()
    activeUpload = undefined
    setState({ upload: undefined, ...(userCancelled ? {} : { uploadError: reason }) })
    if (userCancelled && current.mutationID !== undefined) dismissSend(current.mutationID)
  }

  const prepareUploads = async (sessionID: string, files: readonly FileAttachmentInput[] | undefined, token: number, mutationID?: string) => {
    if (!files?.some((file) => file.uri.startsWith("data:"))) return files
    const owner = transport
    if (!owner || container.state.transport.kind !== "open" || activeUpload) return undefined
    const upload = { controller: new AbortController(), mutationID, cancelledByUser: false }
    activeUpload = upload
    setState({ upload: { sessionID, name: files.find((file) => file.uri.startsWith("data:"))?.name ?? "Attachment", percent: 0 }, uploadError: undefined })
    try {
      const uploaded = await uploadAttachments({ sessionID, files, request: owner.request, signal: upload.controller.signal, transient: transientModelSwitchFailures,
        onProgress: (name, percent) => { if (activeUpload === upload) setState({ upload: { sessionID, name, percent } }) } })
      if (upload.controller.signal.aborted || !isCurrentConnection(owner) || token !== selectionToken || container.state.activeSessionID !== sessionID)
        return undefined
      return uploaded
    } catch (cause) {
      return cause instanceof AttachmentRefused ? cause : undefined
    } finally {
      if (activeUpload === upload) { activeUpload = undefined; setState({ upload: undefined }) }
    }
  }

  const requestFits = (operation: "session.prompt" | "session.command", sessionID: string, input: Readonly<Record<string, unknown>>, files: readonly FileAttachmentInput[] | undefined) => {
    try {
      assertRemoteRequestSize(operation, sessionID, { ...input, ...(files === undefined ? {} : { files: files.map((file) => file.uri.startsWith("data:") ? { ...file, uri: `ycoding-upload://${"x".repeat(36)}` } : file) }) })
      return true
    } catch (cause) {
      setState({ uploadError: cause instanceof Error ? cause.message : "The remote message is too large to send." })
      return false
    }
  }

  const handleStatus = (owner: RemoteTransport, status: RemoteTransportStatus) => {
    // A status from a replaced connection says nothing about the connection that
    // replaced it: it must not overwrite the live transport, clear the live
    // subscription, raise or end the live alerts, or report a rejected credential.
    if (!isCurrentConnection(owner)) return
    if (status.kind !== "open") {
      answeredBy = undefined
      stopNoticeTitleReads()
    }
    const opened = status.kind === "open" && lastStatusKind !== "open"
    const reopened = opened && connectionOpened
    if (status.kind === "open") connectionOpened = true
    if (status.kind === "closed" || status.kind === "reconnecting") {
      resetSessionUsage()
      foregroundConnection.abort()
      foregroundConnection = new AbortController()
      foregroundStream = undefined
      const sessionID = container.state.activeSessionID
      const sent = sessionID && container.state.justSent?.[sessionID]
      if (sessionID && sent && (!sent.stop || sent.foreground) && (sent.admitted || sent.woken || sends.get(sent.id)?.mutation.phase === "admitting"))
        forgetJustSent(sessionID, sent.id)
      stopTeamReads()
      cancelUpload("Attachment upload lost its machine connection. Files were not sent.")
      sends.forEach((progress) => {
        progress.cancelRetry?.()
        progress.cancelRetry = undefined
        if (progress.files?.some((file) => file.uri.startsWith("data:"))) progress.uploadsReady = false
      })
    }
    if (opened) {
      clearSubscriptionResubscribe()
      const team = container.state.team
      if (team?.shellStatus === "unsupported") setState({ team: { ...team, shellStatus: "loading" } })
      const activity = container.state.familyActivity
      if (activity?.status === "unsupported") setState({ familyActivity: { ...activity, status: "loading" } })
      subscriptionLossRetries.set(owner, new Map())
      ownedSubscriptions.set(owner, new Map())
      cancelStatusReload?.()
      cancelStatusReload = undefined
      statusReloadLocal = false
      carouselRefreshPending = false
      carouselRevision += 1
      lastStatusReload = -Infinity
      lastCarouselReload = -Infinity
      carouselRetries = 0
      statusReadOwner = undefined
      statusReadPending = false
      statusReadAttempts = 0
      statusFrameRevision += 1
      statusBaseline = false
      if (!reopened && container.state.carouselStatus !== "ready" && (container.state.carouselSessions?.length ?? 0) === 0) {
        setState({ sessionStatus: container.state.sessionStatus, carouselSessions: [], carouselStatus: "loading" })
      }
      if (reopened) invalidateCatalogReads()
    }
    const rejected = status.kind === "closed" && (status.code === 4401 || status.code === 4403)
    lastStatusKind = status.kind
    if (status.kind === "closed") {
      clearLifecycleChecks()
      cancelSnapshotWork()
      discardBatch()
      stopFormRead()
      clearSubscriptionResubscribe()
      subscriptionLossRetries.delete(owner)
      ownedSubscriptions.delete(owner)
      subscribedSessionID = undefined
      reviewRead = undefined
      const live = container.state.live
      if (live !== undefined && live.sessionID === container.state.activeSessionID && live.status === "live")
        setState({ live: liveOf(live.sessionID, "recovering", { stage: "relay", code: String(status.code), message: relayCloseText(status.reason) }) })
      setState({ teamCues: [],
        ...(container.state.team === undefined ? {} : { team: { ...container.state.team, pageLoading: false, refreshing: false,
          sideChatLoading: false, economicsUnsupported: false, accountingUnsupported: false } }) })
    }
    if (rejected && status.kind === "closed") {
      clearPendingLatency()
      latency.clear()
      latency.clearTrace()
      goalsInFlight.clear()
      submittedGoals.clear()
      clearImageSources()
      clearCatalogs()
      sessionPages = []
      openRootInfo = undefined
      // Relay authorization can reject one revoked device while the browser account
      // remains valid. Tear down only that device, then let the authoritative account
      // answer decide whether the browser is truly signed out.
      sessionsToken += 1
    endScope({
        transport: status,
        connection: deviceConnection(container.state.devices.filter((device) => device.status === "active" && device.online).length),
        activeDeviceID: undefined,
        advertised: [],
        sessions: [],
        sessionGroups: [],
        selectedWorkspaceID: undefined,
        sessionListStatus: "idle",
        sessionListNotice: undefined,
        sessionPageLoading: false,
        sessionPaginationLoading: false,
        sessionHasNext: false,
        sessionHasPrevious: false,
        selectedSessionInfo: undefined,
        sessionUsage: undefined,
        team: undefined, familyActivity: undefined,
        teamCues: [],
        drafts: {},
        queuedPromptDrafts: {},
        promptDraftFocus: undefined,
        mutations: container.state.mutations.filter((mutation) => !isGoalSetting(mutation)),
        mutationToasts: (container.state.mutationToasts ?? []).filter((toast) => !container.state.mutations.some((mutation) => isGoalSetting(mutation) && mutation.id === toast.id)),
        sessionCreation: undefined,
        activeSessionID: undefined,
        view: undefined,
        live: undefined,
        confirmedModelSwitches: {},
        notice: status.reason,
      })
      endAlerts()
      void api.load()
      return
    }
    setState({ transport: status, connection: offlineEpisode !== undefined && status.kind !== "closed" ? container.state.connection : connectionFor(owner, status, container.state.activeDeviceID), notifications: delivery.entries(),
      ...(status.kind !== "open" && container.state.noticeKind === "recovery" ? { notice: undefined } : {}),
      ...(status.kind === "closed" ? { lastRelayDrop: { code: status.code, reason: status.reason } } : {}) })
    syncInteraction()
    if (reopened) latencyUnsupported = false
    if (opened) queueMicrotask(() => { if (isCurrentConnection(owner) && container.state.transport.kind === "open") void api.readTelemetryConsent() })
    if (status.kind === "open") scheduleLatencyUpload()
    if (opened) {
      void loadNotices(owner)
      for (const [id, intent] of archiveIntents) if (intent.checking) void reconcileLifecycle(owner, id)
      for (const mutation of container.state.mutations) {
        if (mutation.kind === "remove" && mutation.state === "unknown") void reconcileLifecycle(owner, mutation.sessionID, mutation.id)
      }
    }
    if (opened) {
      if (container.state.sessionListStatus !== "ready") setState({ sessionListStatus: "loading" })
      void refreshSessionGroups(owner)
      if (reopened || Object.keys(container.state.catalogs).length > 0) refreshCatalogs()
    }
    if (status.kind === "open" && container.state.activeSessionID !== undefined) {
      void readSessionStatus(owner)
      if (opened && !reopened && subscribedSessionID !== container.state.activeSessionID)
        void recoverLive(owner, "reconnect")
    }
    if (reopened) {
      cancelSessionsFrameWindow?.()
      cancelSessionsFrameWindow = undefined
      sessionsFrameQueued = false
      signalRecovery()
      invalidateReads()
    }
  }

  const permissionSession = (requestID: string, fallback: string): string => {
    const pending = container.state.view?.requests.find((entry) => entry.kind === "permission" && entry.id === requestID)
    return pending?.kind === "permission" ? pending.sessionID ?? fallback : fallback
  }

  const matchesAdmission = (value: unknown, mutation: PendingMutation) => {
    const receipt: unknown = value && typeof value === "object" && "data" in value ? value.data : undefined
    return receipt !== null && typeof receipt === "object" && "id" in receipt && receipt.id === mutation.id &&
      "sessionID" in receipt && receipt.sessionID === mutation.sessionID && "type" in receipt && receipt.type === "user" &&
      "delivery" in receipt && receipt.delivery === mutation.input.delivery
  }

  const request = async (
    mutation: PendingMutation,
    options: { readonly sessionID?: string; readonly operation?: RemoteOperation; readonly input?: Readonly<Record<string, unknown>>; readonly retain?: boolean; readonly placement?: string } = {},
  ): Promise<RemoteRequestOutcome> => {
    const operation = options.operation ?? mutation.operation
    const trackedSend = sends.has(mutation.id)
    if (operation === "session.prompt" && !placementReady(options.placement ?? options.sessionID)) {
      const message = "Session placement is not available for sending."
      if (!trackedSend) finishMutation(mutation.id, "failed", message)
      return { status: "failed", error: { code: "invalid_message", message } }
    }
    const active = transport
    if (!active) {
      if (!trackedSend) finishMutation(mutation.id, "failed", "The relay connection is not open")
      return { status: "unavailable", reason: "not-connected" }
    }
    const progress = sends.get(mutation.id)
    const token = selectionToken
    const input = options.input ?? mutation.input
    if (options.sessionID === container.state.activeSessionID && (operation === "session.compact" || operation === "session.switchModel")) headValidator = undefined
    const priorModel = container.state.view?.id === options.sessionID ? container.state.view?.model : undefined
    if (progress !== undefined) progress.mutation = mutation
    setState({ mutations: container.state.mutations.some((entry) => entry.id === mutation.id)
      ? container.state.mutations.map((entry) => entry.id === mutation.id ? mutation : entry)
      : [...container.state.mutations, mutation] })
    const jobID = mutation.kind === "compact" && typeof mutation.input.id === "string" ? mutation.input.id : undefined
    const jobSettled = jobID === undefined ? undefined : new Promise<RemoteRequestOutcome>((resolve) => compactionWaiters.set(jobID, resolve))
    const answered = active.request(operation, { sessionID: options.sessionID, input,
      ...(operation === "session.compact" || operation === "session.switchModel"
          ? { timeoutMs: RemoteLimits.compactionTimeoutMs } : {}) })
    const settled = await (jobSettled === undefined ? answered : Promise.race([answered, jobSettled]))
    if (operation === "session.command" && settled.status === "ok" && !matchesAdmission(settled.value, mutation))
      return { status: "unknown", error: { code: "outcome_unknown", message: "The command receipt did not match this request." } }
    if (jobID !== undefined && settled.status === "ok" && settled.value !== undefined) {
      const result: unknown = typeof settled.value === "object" && settled.value !== null ? Reflect.get(settled.value, "data") : undefined
      if (typeof result !== "object" || result === null || (Reflect.get(result, "requestID") ?? Reflect.get(result, "id")) !== jobID || Reflect.get(result, "sessionID") !== options.sessionID)
        return settleCompaction(jobID, "unknown", "The machine did not report the requested compaction job")
      if (Reflect.get(result, "status") === "failed") {
        const failure = Reflect.get(result, "failure")
        return settleCompaction(jobID, "failed", typeof failure === "string" ? `Compaction failed: ${failure}` : undefined)
      }
    }
    const outcome = operation === "session.switchModel"
      ? await confirmModelSwitch(active, token, options.sessionID, readModelRef(input.model), priorModel, settled) : settled
    if (outcome.status === "ok") {
      if (jobID !== undefined) compactionWaiters.delete(jobID)
      const view = container.state.view
      const retireReview = mutation.kind === "review" && view?.id === mutation.sessionID && view.review !== undefined &&
        isCurrentConnection(active) && token === selectionToken
      if (retireReview && reviewRead?.owner === active && reviewRead.token === token) reviewRead.retired.add(mutation.id)
      setState({ ...(retireReview && view.review ? { view: { ...view, review: { ...view.review,
        items: view.review.items.filter(item => `review_${item.itemID}` !== mutation.id) } } } : {}),
        ...(options.retain ? {} : { mutations: container.state.mutations.filter((entry) => entry.id !== mutation.id) }),
        mutationToasts: (container.state.mutationToasts ?? []).filter((entry) => entry.id !== mutation.id) })
      if (!options.retain) {
        sends.get(mutation.id)?.cancelRetry?.()
        sends.delete(mutation.id)
      }
      return outcome
    }
    if (jobID !== undefined && jobSettled !== undefined && compactionWaiters.has(jobID)) {
      const job = compactionJob(mutation)
      if (job?.status === "completed") return settleCompaction(jobID, "completed")
      if (job?.status === "failed") return settleCompaction(jobID, "failed", `Compaction failed: ${job.failureCode ?? "unknown failure"}`)
      if (job !== undefined) return jobSettled
      compactionWaiters.delete(jobID)
    }
    if (trackedSend) return outcome
    if (outcome.status === "unknown" && mutation.kind === "remove") {
      finishMutation(mutation.id, "unknown", `Deletion unconfirmed: ${outcome.error.message}. Checking the original Session.`)
      return outcome
    }
    if (outcome.status === "unknown") {
      finishMutation(
        mutation.id,
        "unknown",
        `Outcome unknown: ${outcome.error.message}. ${operation === "session.switchModel"
          ? "Inspect the current Session before deciding whether another action is needed."
          : "Retry only if you want to send it again."}`,
      )
      return outcome
    }
    if (outcome.status === "failed") {
      finishMutation(mutation.id, "failed", outcome.error.message)
      return outcome
    }
    finishMutation(mutation.id, "failed", describeOutcome(outcome, mutation.label))
    return outcome
  }

  const confirmModelSwitch = async (
    owner: RemoteTransport,
    token: number,
    sessionID: string | undefined,
    model: ModelRefView | undefined,
    prior: ModelRefView | undefined,
    outcome: RemoteRequestOutcome,
  ): Promise<RemoteRequestOutcome> => {
    if (outcome.status !== "unknown" || model === undefined || sessionID === undefined || token !== selectionToken ||
      !isCurrentConnection(owner) || container.state.activeSessionID !== sessionID) return outcome
    if (model.profile !== undefined && (prior === undefined || model.id === prior.id && model.providerID === prior.providerID &&
      model.variant === prior.variant && model.profile === prior.profile)) return outcome
    const read = await owner.request("session.get", { sessionID, timeoutMs: 5_000 })
    if (token !== selectionToken || !isCurrentConnection(owner) || container.state.activeSessionID !== sessionID) return outcome
    const confirmed = readSessionInfo(read.status === "ok" && typeof read.value === "object" && read.value !== null ? Reflect.get(read.value, "data") : undefined)
    if (confirmed?.id !== sessionID || confirmed.model?.id !== model.id || confirmed.model.providerID !== model.providerID ||
      confirmed.model.variant !== model.variant || confirmed.model.profile !== model.profile) return outcome
    setState({
      ...(container.state.view?.id === sessionID ? { view: { ...container.state.view, model: confirmed.model } } : {}),
      ...(container.state.selectedSessionInfo?.id === sessionID
        ? { selectedSessionInfo: { ...container.state.selectedSessionInfo, model: confirmed.model, modelLabel: modelLabel(confirmed.model) } } : {}),
    })
    return { status: "ok", value: null }
  }

  /**
   * A compaction's durable job outlives its request: the connector answers only
   * after the job settles, so a slow job can outrun the request timeout while the
   * transcript already shows it running. The job's events settle the mutation.
   */
  const compactionWaiters = new Map<string, (outcome: RemoteRequestOutcome) => void>()

  const compactionJob = (mutation: PendingMutation) => {
    if (container.state.activeSessionID !== mutation.sessionID) return undefined
    const job = container.state.view?.messages.find((message) => message.kind === "compaction" && message.jobID === mutation.input.id)
    return job?.kind === "compaction" ? job : undefined
  }

  const settleCompaction = (jobID: string, status: "completed" | "failed" | "unknown", detail?: string): RemoteRequestOutcome => {
    const mutation = container.state.mutations.find((entry) => entry.kind === "compact" && entry.input.id === jobID && entry.state === "sending")
    const waiter = compactionWaiters.get(jobID)
    compactionWaiters.delete(jobID)
    const message = detail ?? (status === "failed" ? "Compaction failed" : "The connection closed before the compaction settled")
    const outcome: RemoteRequestOutcome = status === "completed" ? { status: "ok", value: undefined }
      : status === "failed" ? { status: "failed", error: { code: "internal_error", message } }
      : { status: "unknown", error: { code: "outcome_unknown", message } }
    if (mutation !== undefined && status === "completed")
      setState({ mutations: container.state.mutations.filter((entry) => entry.id !== mutation.id),
        mutationToasts: (container.state.mutationToasts ?? []).filter((entry) => entry.id !== mutation.id) })
    if (mutation !== undefined && status !== "completed")
      finishMutation(mutation.id, status, status === "failed" ? message : `Outcome unknown: ${message}. Retry only if you want to send it again.`)
    waiter?.(outcome)
    return outcome
  }

  const finishMutation = (id: string, mutationState: PendingMutation["state"], detail: string, phase?: PendingMutation["phase"]) => {
    const progress = sends.get(id)
    const mutation = container.state.mutations.find((entry) => entry.id === id) ?? progress?.mutation
    if (mutation === undefined) return
    if (mutationState === "failed" || mutationState === "unknown") forgetJustSent(mutation.sessionID, id)
    const next = { ...mutation, state: mutationState, detail, ...(phase === undefined ? {} : { phase }) }
    if (progress !== undefined) progress.mutation = next
    if (progress !== undefined && progress.deviceID !== container.state.activeDeviceID) return
    const mutations = container.state.mutations.map((entry) => entry.id === id ? next : entry)
    if (progress !== undefined) {
      setState({ mutations })
      return
    }
    setState({
      mutations,
      mutationToasts: [...(container.state.mutationToasts ?? []).filter((entry) => entry.id !== id), { id, label: mutation.label, state: mutationState === "unknown" ? "unknown" as const : "failed" as const, detail, sessionID: mutation.sessionID }].slice(-3),
    })
  }

  const reconcileSessionStatus = (view: SessionView, status: NonNullable<RemoteStoreState["sessionStatus"]>, parentID?: string): SessionView => {
    if (parentID !== undefined && !container.state.sessions.some((row) => row.id === parentID) &&
      !container.state.carouselSessions?.some((row) => row.id === parentID)) return view
    if (view.status === "failed" || view.status === "interrupted") return view
    if (parentID === undefined && status.running.has(view.id)) {
      if (view.executionObserved === "settled" && !(container.state.team?.rootID === view.id && container.state.team.shells.some(shell => shell.status === "running")))
        return view
      return view.status === "running" ? view : { ...view, status: "running" }
    }
    if (status.running.has(parentID ?? view.id)) return view
    if (view.status !== "running" && view.executionStarted === undefined) return view
    return { ...clearAssistantRetry(view), status: "idle", executionStarted: undefined, executionObserved: undefined }
  }

  /** The reader's rows above a new snapshot that does not reach them. They are read again right after it. */
  const readerRows = (base: SessionView, history: RemoteStoreState["history"], fresh: ReadonlySet<string>): HistoryWindow | undefined => {
    const hole = base.messages.findIndex((message) => message.id === history?.gap?.after)
    const meeting = base.messages.findIndex((message) => fresh.has(message.id))
    const joined = meeting >= 0 && hole < 0
    const kept = base.messages.slice(0, joined ? meeting : hole < 0 ? base.messages.length : hole + 1).filter((message) => !pendingTranscriptMessage(message) && !fresh.has(message.id))
    const gap = joined ? undefined : lastEdge(kept, edges())
    const above = joined ? kept : kept.slice(0, kept.findIndex((message) => message.id === gap) + 1)
    if (!above.some((message) => message.id === reader) || !joined && gap === undefined) return undefined
    return { messages: above, ...(history?.before === undefined ? {} : { before: history.before }), ...(gap === undefined ? {} : { gap }) }
  }

  /**
   * Applies a canonical snapshot. A body that is not a session projection, or a
   * snapshot below the same source's durable watermark, is refused so the visible
   * transcript is never erased or rewound.
   */
  const applySnapshot = (owned: HydrationWindow, payload: unknown, validator: HeadValidator | undefined): {
    readonly view: SessionView; readonly history: NonNullable<RemoteStoreState["history"]>; readonly heldReader: boolean; readonly parentID?: string; readonly validator?: HeadValidator; readonly selectedSessionInfo?: SessionInfoView
  } | "invalid" | "stale" => {
    if (owned.overflow || hydration !== owned) return "stale"
    const sessionID = owned.sessionID
    const snapshot = projectedSnapshot(payload)
    if (snapshot === undefined || snapshot.watermark === undefined) return "invalid"
    if (snapshot.sessionID !== undefined && snapshot.sessionID !== sessionID || snapshot.watermarkSessionID !== undefined && snapshot.watermarkSessionID !== sessionID) return "invalid"
    const previous = container.state.view
    const base = previous?.id === sessionID && snapshot.sourceEpoch !== undefined && previous.sourceEpoch === snapshot.sourceEpoch ? previous : undefined
    const unchanged = snapshot.headUnchanged === true
    if (unchanged && (validator === undefined || snapshot.headToken !== undefined && snapshot.headToken !== validator.token)) return "invalid"
    if (unchanged && (!ownsHeadValidator(validator) || base === undefined)) return "stale"
    if (base?.watermark !== undefined && snapshot.watermark < base.watermark) return "stale"
    const freshIDs = new Set(snapshot.messages.map((message) => message.id))
    const head = snapshot.messages.find((message) => !isCompactionRecord(message))
    const modern = typeof payload === "object" && payload !== null && assembled.has(payload)
    const overlap = !modern && base !== undefined && pagedHistory && snapshot.before !== undefined && head !== undefined && historyRows.has(head.id)
      ? base.messages.findIndex((message) => message.id === head.id && !pendingTranscriptMessage(message)) : -1
    const reading = !unchanged && overlap <= 0 && base !== undefined && reader !== undefined && !freshIDs.has(reader)
      ? readerRows(base, container.state.history, freshIDs) : undefined
    const before = unchanged || overlap > 0 ? container.state.history?.before : reading === undefined ? snapshot.before : reading.before
    const gap = unchanged || overlap > 0 ? container.state.history?.gap?.after : reading?.gap
    const prefix = reading?.messages ?? (overlap > 0 ? base!.messages.slice(0, overlap).filter((message) => historyRows.has(message.id) && !freshIDs.has(message.id)) : [])
    const combined = unchanged ? base!.messages : [
      ...prefix,
      ...(base?.messages.filter((message, index) => !freshIDs.has(message.id) &&
        (index >= overlap || !historyRows.has(message.id)) && pendingTranscriptMessage(message)) ?? []),
      ...keepParts(snapshot.messages, base?.messages),
    ]
    const samePosition = base?.watermark === snapshot.watermark
    const compactionIndex = snapshot.messages.findLastIndex((message) => message.kind === "compaction" && message.status === "completed")
    const compacted = compactionIndex >= 0 && compactionIndex > snapshot.messages.findLastIndex((message) => message.kind === "assistant")
    // A snapshot owns the transcript window; requests, guardrail decisions and autonomy belong to the Session reads, which rerun after every applied reload.
    const reads = base === undefined && previous?.id === sessionID
      ? { requests: previous.requests, requestsStatus: previous.requestsStatus, requestReadiness: previous.requestReadiness, ...(previous.guardrailDecisions === undefined ? {} : { guardrailDecisions: previous.guardrailDecisions }), ...(previous.autonomy === undefined ? {} : { autonomy: previous.autonomy }) }
      : {}
    const projected: SessionView = {
      ...(base ?? createSessionView(sessionID)),
      ...reads,
      id: sessionID,
      messages: unchanged ? combined : withCurrentCompactions(combined),
      ...(!unchanged && !samePosition && base?.executionObserved && !owned.events.some(event =>
        typeof event === "object" && event !== null && String(Reflect.get(event, "type")).startsWith("session.execution.")) &&
        combined.at(-1)?.id !== base.messages.at(-1)?.id ? { executionObserved: undefined, executionStarted: undefined, status: "idle" as const } : {}),
      generationSpeed: snapshot.generationSpeed ?? base?.generationSpeed,
      prediction: snapshot.prediction,
      contextWindow: unchanged || samePosition ? base?.contextWindow : snapshot.contextWindow ?? (compacted ? undefined : base?.contextWindow),
      contextHistory: unchanged || samePosition ? base?.contextHistory : snapshot.contextHistory ?? base?.contextHistory,
      ...(snapshot.title === undefined ? {} : { title: snapshot.title }),
      ...(snapshot.sessionID !== sessionID || snapshot.scope === undefined ? {} : { scope: snapshot.scope, revert: snapshot.revert }),
      ...(snapshot.agent === undefined && !unchanged ? {} : { agent: snapshot.agent }),
      ...(snapshot.model === undefined && !unchanged ? {} : { model: snapshot.model }),
      ...(snapshot.archived === undefined ? {} : { archived: snapshot.archived }),
      ...(snapshot.removed === undefined ? {} : { removed: snapshot.removed }),
      watermark: snapshot.watermark,
      ...(snapshot.sourceEpoch === undefined ? {} : { sourceEpoch: snapshot.sourceEpoch }),
    }
    const resident = withUnsyncedSendMessages(sessionID, projected)
    const view = container.state.sessionStatus === undefined ? resident : reconcileSessionStatus(resident, container.state.sessionStatus,
      snapshot.parentID ?? (container.state.selectedSessionInfo?.id === sessionID ? container.state.selectedSessionInfo.parentID : undefined))
    if (!unchanged) {
      sealed = { sessionID, parts: capSet(new Set(sealedPartKeys(view.messages)), sealedPartsLimit) }
    }
    const events = owned.events.filter((event) => {
      const { sourceEpoch } = readEventSequence(event)
      return sourceEpoch === undefined || sourceEpoch === snapshot.sourceEpoch
    })
    const streamed = new Map(base === undefined ? undefined : owned.streamed)
    const coveredRetries = new Map<string, number>()
    for (const [index, event] of events.entries()) {
      if (typeof event !== "object" || event === null || Reflect.get(event, "type") !== "session.retry.scheduled") continue
      const data = Reflect.get(event, "data")
      const id = typeof data === "object" && data !== null ? Reflect.get(data, "assistantMessageID") : undefined
      if (typeof id !== "string") continue
      for (const key of streamed.keys()) if (key.startsWith(`${id}:`)) streamed.delete(key)
      const { seq } = readEventSequence(event)
      if (seq !== undefined && seq <= snapshot.watermark) coveredRetries.set(id, index)
    }
    let hydrated: SessionView = unchanged ? view : { ...view, messages: carryStreamedText(view.messages, streamed) }
    let watermark = snapshot.watermark
    let bounds: HistoryWindow = { messages: hydrated.messages, ...(before === undefined ? {} : { before }), ...(gap === undefined ? {} : { gap }) }
    let compactedDuringRead = false
    let archiveEventApplied = false
    for (const [index, event] of events.entries()) {
      const aggregate = readAggregateID(event)
      const seq = aggregate === undefined || aggregate === sessionID ? readEventSequence(event).seq : undefined
      const assistantID = ephemeralAssistantID(event)
      if (assistantID !== undefined && index < (coveredRetries.get(assistantID) ?? -1)) continue
      if (seq !== undefined && seq <= watermark || !acceptsPartEvent(hydrated, event, ephemeralPartKey(event))) continue
      const type = event && typeof event === "object" ? Reflect.get(event, "type") : undefined
      if (typeof type === "string" && type.startsWith("session.compaction.")) compactedDuringRead = true
      if (type === "session.archived" || type === "session.unarchived") archiveEventApplied = true
      const changed = applySessionEvent(hydrated, event, now())
      if (type === "session.input.deleted") bounds = reanchorHistory({ ...bounds, messages: hydrated.messages }, changed.messages, edges())
      hydrated = changed
      if (seq !== undefined) {
        historyChanges.note(type, Reflect.get(event as object, "data"), seq)
        watermark = seq
      }
    }
    snapshotsApplied += 1
    if (!unchanged) pagedHistory = overlap > 0
    if (!unchanged && transport?.hasMatchingContract() === false) rememberOlderPage(snapshot.messages, snapshot.before)
    if (!unchanged) historyRows = new Set([...freshIDs, ...prefix.map((message) => message.id)])
    const deviceID = container.state.activeDeviceID
    const token = unchanged ? validator?.token : snapshot.headToken
    const confirmed = token !== undefined && snapshot.sourceEpoch !== undefined && deviceID !== undefined && !compactedDuringRead &&
      snapshot.sessionID === sessionID && snapshot.watermarkSessionID === sessionID && snapshot.scope !== undefined &&
      hydrated.messages === projected.messages && projected.messages.every((message) => historyRows.has(message.id) && (message.kind !== "oversized" || message.state === "parts"))
      ? { token, deviceID, sessionID, sourceEpoch: snapshot.sourceEpoch, limit: historyPageSize, before } : undefined
    const selected = container.state.selectedSessionInfo
    const rawHeadInfo = typeof payload === "object" && payload !== null ? readSessionInfo(Reflect.get(payload, "session")) : undefined
    const archiveEdit = sessionArchiveEdits.get(sessionID)
    const newerArchiveEdit = archiveEdit !== undefined && archiveEdit.epoch > owned.archiveEpoch ? archiveEdit : undefined
    const headInfo = rawHeadInfo?.id === sessionID && newerArchiveEdit !== undefined
      ? applySessionArchiveRow(rawHeadInfo, newerArchiveEdit.archived, newerArchiveEdit.removed, newerArchiveEdit.removedAt)
      : rawHeadInfo?.id === sessionID && archiveEventApplied && hydrated.archived !== undefined
        ? applySessionArchiveRow(rawHeadInfo, hydrated.archived, hydrated.removed)
        : rawHeadInfo
    const moved = headInfo?.id === sessionID && selected?.id === sessionID && selected.directory !== undefined && headInfo.directory !== undefined && catalogLocation(headInfo) !== catalogLocation(selected)
    const archiveChanged = headInfo?.id === sessionID && selected?.id === sessionID && (headInfo.archived !== selected.archived || headInfo.removed !== selected.removed || headInfo.removedAt !== selected.removedAt)
    const info = unchanged
      ? headInfo
      : moved
        ? applySessionArchiveRow({ ...selected, projectID: headInfo.projectID, directory: headInfo.directory, workspaceID: headInfo.workspaceID,
            title: hydrated.title ?? selected.title, agent: hydrated.agent ?? selected.agent, model: hydrated.model ?? selected.model,
            modelLabel: modelLabel(hydrated.model) ?? selected.modelLabel }, headInfo.archived, headInfo.removed, headInfo.removedAt)
        : archiveChanged
          ? applySessionArchiveRow({ ...selected, title: hydrated.title ?? selected.title, agent: hydrated.agent ?? selected.agent,
              model: hydrated.model ?? selected.model, modelLabel: modelLabel(hydrated.model) ?? selected.modelLabel }, headInfo.archived, headInfo.removed, headInfo.removedAt)
          : undefined
    const selectedSessionInfo = info?.id === sessionID && selected?.id === sessionID
      ? { ...info, running: selected.running, attention: selected.attention, failed: selected.failed, lost: selected.lost } : info
    if (!unchanged) rememberPages(payload, false)
    const held = withinLimits({ ...hydrated, watermark }, { status: "idle", ...(bounds.before === undefined ? {} : { before: bounds.before }), ...(bounds.gap === undefined ? {} : { gap: { after: bounds.gap } }) })
    return { view: held.view, history: held.history ?? { status: "idle" }, heldReader: reading !== undefined, parentID: snapshot.parentID, validator: confirmed, selectedSessionInfo }
  }

  const loadTodos = async (owner: RemoteTransport, sessionID: string, token: number, admitted?: Promise<boolean>) => {
    const read = { sessionID, live: undefined as readonly TodoView[] | undefined }
    todoRead = read
    try {
      const outcome = await owner.request("session.todo.list", { sessionID, signal: selectionReads.signal, timeoutMs: 5_000 }).catch(() => undefined)
      if (admitted !== undefined && !await admitted) return
      if (token !== selectionToken || !isCurrentConnection(owner) || container.state.activeSessionID !== sessionID || todoRead !== read) return
      const loaded = outcome?.status === "ok" ? readTodos(typeof outcome.value === "object" && outcome.value !== null ? Reflect.get(outcome.value, "data") : undefined) : undefined
      setState({ todos: read.live ?? (loaded === undefined ? container.state.todos : reuseTodos(container.state.todos, loaded)) })
    } finally { if (todoRead === read) todoRead = undefined }
  }

  const loadPendingInputs = async (owner: RemoteTransport, sessionID: string, token: number, admitted?: Promise<boolean>, carryRetained?: ReadonlySet<string>) => {
    const read = { sessionID, token, promoted: new Set<string>(), refreshIDs: new Set<string>(), retained: new Set([...container.state.mutations
      .filter((mutation) => mutation.sessionID === sessionID && (mutation.kind === "prompt" || mutation.kind === "command"))
      .map((mutation) => mutation.id), ...(carryRetained ?? [])]) }
    pendingRead = read
    let followUp: Set<string> | undefined
    try {
      const outcome = await owner.request("session.pending.list", { sessionID, signal: selectionReads.signal })
      if (admitted !== undefined && !await admitted) return false
      if (token !== selectionToken || !isCurrentConnection(owner) || container.state.activeSessionID !== sessionID || pendingRead !== read || !container.state.view) return false
      if (outcome.status === "failed") {
        setState({ notice: outcome.error.code === "unknown_operation"
          ? "Update the connected device to restore pending prompts."
          : describeOutcome(outcome, "Pending prompts") })
        return false
      }
      const pending = outcome.status === "ok" ? readPendingInputs(outcome.value, sessionID) : undefined
      if (pending === undefined) return false
      const retained = new Set([...read.retained, ...container.state.mutations.filter((mutation) => mutation.sessionID === sessionID && (mutation.kind === "prompt" || mutation.kind === "command")).map((mutation) => mutation.id)])
      const confirmed = new Set([...pending.map((entry) => entry.id),
        ...container.state.view.messages.flatMap((message) => message.kind === "user" && message.state !== "pending" || message.kind === "synthetic" && !message.pending ? [message.id] : [])])
      const resolved = container.state.mutations.filter((mutation) => (mutation.kind === "prompt" || mutation.kind === "command") && mutation.sessionID === sessionID && confirmed.has(mutation.id) &&
        (!sends.has(mutation.id) || confirmSend(mutation.id)))
      setState({ view: reconcilePendingInputs(container.state.view, pending.filter((entry) => !read.promoted.has(entry.id)), retained),
        mutations: container.state.mutations.filter((mutation) => !resolved.includes(mutation)),
        mutationToasts: container.state.mutationToasts?.filter((toast) => !resolved.some((mutation) => mutation.id === toast.id)) })
      const missing = [...read.refreshIDs].filter((id) => !read.promoted.has(id) &&
        !pending.some((entry) => entry.id === id && entry.kind === "user" && entry.editRevision !== undefined))
      if (missing.length > 0) followUp = new Set(missing)
    } finally { if (pendingRead === read) pendingRead = undefined }
    if (followUp !== undefined && token === selectionToken && isCurrentConnection(owner) && container.state.activeSessionID === sessionID)
      void loadPendingInputs(owner, sessionID, token, undefined, followUp)
    return true
  }

  const withRequestReadiness = (view: SessionView, changes: NonNullable<SessionView["requestReadiness"]>): SessionView => {
    const requestReadiness = { ...view.requestReadiness, ...changes }
    const statuses = [requestReadiness.form, requestReadiness.permission, requestReadiness.guardrail]
    const requestsStatus = statuses.includes(false) ? "error" : statuses.every(Boolean) ? "ready" : undefined
    return { ...view, requestReadiness, requestsStatus }
  }

  let formReadRevision = 0
  const stopFormRead = () => {
    formReadRevision++
    cancelFormRead?.()
    cancelFormRead = undefined
  }

  const retryableFormRead = (outcome: RemoteRequestOutcome) => outcome.status !== "ok" && !(outcome.status === "failed" && permanentFormReadFailures.has(outcome.error.code))

  /** A pending Form is announced once, so a list read that did not settle is read again with backoff until it does. */
  const scheduleFormRead = (owner: RemoteTransport, sessionID: string, token: number, attempt: number, notice: string | undefined) => {
    stopFormRead()
    if (attempt >= maxFormReadRetries) return
    cancelFormRead = schedule(() => {
      cancelFormRead = undefined
      void reloadForms(owner, sessionID, token, attempt, notice)
    }, 500 * 2 ** attempt)
  }

  let familyNotices = 0
  let pendingFamilyList: { readonly owner: RemoteTransport; readonly sessionID: string; readonly token: number; again: boolean } | undefined
  const loadFamilyRequests = async (owner: RemoteTransport, sessionID: string, token: number): Promise<void> => {
    if (pendingFamilyList?.owner === owner && pendingFamilyList.sessionID === sessionID && pendingFamilyList.token === token) {
      pendingFamilyList.again = true
      return
    }
    const read = { owner, sessionID, token, again: false }
    pendingFamilyList = read
    const during = { sessionID, live: [] as { readonly event: unknown; readonly at: number }[] }
    requestReads.add(during)
    try {
      const input = { sessionID, signal: selectionReads.signal }
      const [permissions, guardrails] = await Promise.all([
        owner.request("session.permission.list", { ...input, input: { family: true } }),
        owner.request("session.guardrail.request.list", input),
      ])
      const view = container.state.view
      if (pendingFamilyList !== read || token !== selectionToken || !isCurrentConnection(owner) || view?.id !== sessionID) return
      const listed = [
        ...(permissions.status === "ok" ? readPermissionRequests(permissions.value, now()) : view.requests.filter((request) => request.kind === "permission")),
        ...(guardrails.status === "ok" ? readGuardrailRequests(guardrails.value, now()) : view.requests.filter((request) => request.kind === "guardrail")),
        ...view.requests.filter((request) => request.kind === "form"),
      ]
      setState({ view: withRequestReadiness(replaceRequests(view, during.live.reduce<readonly PendingRequestView[]>(
        (current, item) => applySessionEvent({ ...view, requests: current }, item.event, item.at).requests,
        listed,
      )), { permission: permissions.status === "ok", guardrail: guardrails.status === "ok" }) })
    } finally {
      requestReads.delete(during)
      if (pendingFamilyList === read) {
        pendingFamilyList = undefined
        if (read.again && token === selectionToken && isCurrentConnection(owner)) void loadFamilyRequests(owner, sessionID, token)
      }
    }
  }

  const reloadForms = async (owner: RemoteTransport, sessionID: string, token: number, attempt: number, notice: string | undefined) => {
    const owns = () => token === selectionToken && isCurrentConnection(owner) && container.state.activeSessionID === sessionID && container.state.view?.id === sessionID
    if (!owns()) return
    stopFormRead()
    const revision = formReadRevision
    const read = { sessionID, live: [] as { readonly event: unknown; readonly at: number }[] }
    requestReads.add(read)
    try {
      const outcome = await owner.request("session.form.list", { sessionID, signal: selectionReads.signal })
      const view = container.state.view
      if (!owns() || view === undefined || revision !== formReadRevision) return
      if (outcome.status !== "ok") {
        setState({ view: withRequestReadiness(view, { form: false }) })
        if (retryableFormRead(outcome)) scheduleFormRead(owner, sessionID, token, attempt + 1, notice)
        return
      }
      const listed = readFormRequests(outcome.value, now()).filter((request) => request.form.sessionID === sessionID)
      const formEvents = read.live.filter((item) => typeof item.event === "object" && item.event !== null && String(Reflect.get(item.event, "type")).startsWith("form."))
      const requests = formEvents.reduce<readonly PendingRequestView[]>(
        (current, item) => applySessionEvent({ ...view, requests: current }, item.event, item.at).requests,
        [...view.requests.filter((request) => request.kind !== "form"), ...listed],
      )
      setState({ view: withRequestReadiness(replaceRequests(view, requests), { form: true }), ...(notice !== undefined && container.state.notice === notice ? { notice: undefined } : {}) })
    } finally { requestReads.delete(read) }
  }

  /** `admitted` holds the results until the selection's subscription is confirmed; they are dropped if it is refused. */
  const loadSessionReads = async (sessionID: string, token: number, notice?: string, admitted?: Promise<boolean>) => {
    const active = transport
    if (!active) return
    const socket = ownedSubscriptions.get(active)
    const input = { sessionID, signal: selectionReads.signal }
    const requestsDuringRead = { sessionID, live: [] as { readonly event: unknown; readonly at: number }[] }
    requestReads.add(requestsDuringRead)
    const familyMark = familyNotices
    stopFormRead()
    const revision = formReadRevision
    void loadTodos(active, sessionID, token, admitted)
    readSessionUsageTotal(active, sessionID, token)
    try {
      const [autonomy, permissions, guardrails, forms, guardrailStatus] = await Promise.all([
        active.request("session.autonomy.get", input),
        active.request("session.permission.list", { ...input, input: { family: true } }),
        active.request("session.guardrail.request.list", input),
        active.request("session.form.list", input),
        active.request("session.guardrail.status", input),
      ])
      if (admitted !== undefined && !await admitted) return
      if (token !== selectionToken || container.state.activeSessionID !== sessionID || !isCurrentConnection(active) || ownedSubscriptions.get(active) !== socket) return
      const view = container.state.view
      if (!view || view.id !== sessionID) return
      const requests = [
        ...(permissions.status === "ok" ? readPermissionRequests(permissions.value, now()) : view.requests.filter((request) => request.kind === "permission")),
        ...(guardrails.status === "ok" ? readGuardrailRequests(guardrails.value, now()) : view.requests.filter((request) => request.kind === "guardrail")),
        ...(revision === formReadRevision && forms.status === "ok" ? readFormRequests(forms.value, now()).filter((request) => request.form.sessionID === sessionID) : view.requests.filter((request) => request.kind === "form")),
      ]
      const withRequests = replaceRequests(view, requestsDuringRead.live.reduce<readonly PendingRequestView[]>(
        (current, item) => applySessionEvent({ ...view, requests: current }, item.event, item.at).requests,
        requests,
      ))
      const decisions = guardrailStatus.status === "ok" ? readGuardrailDecisions(guardrailStatus.value, sessionID) : undefined
      const listedView = withRequestReadiness(withRequests, {
        permission: permissions.status === "ok",
        guardrail: guardrails.status === "ok",
        ...(revision === formReadRevision ? { form: forms.status === "ok" } : {}),
      })
      const withDecisions = decisions === undefined ? listedView : { ...listedView,
        guardrailDecisions: mergeGuardrailDecisions(decisions, withRequests.guardrailDecisions ?? []),
      }
      const failure = [autonomy, permissions, guardrails, ...(revision === formReadRevision ? [forms] : [])].find(
        (outcome) => outcome.status !== "ok",
      )
      const incoming = autonomy.status === "ok" ? readAutonomy(autonomy.value) : undefined
      setState({
        view: incoming && (incoming.revision ?? -1) >= (withDecisions.autonomy?.revision ?? -1)
          ? { ...withDecisions, autonomy: incoming } : withDecisions,
        ...(notice === undefined
          ? failure === undefined
            ? {}
            : { notice: describeOutcome(failure, "Session state") }
          : { notice }),
      })
      reconcileGoalDraft(sessionID, container.state.view?.autonomy?.goalRequest)
      if (familyMark !== familyNotices) void loadFamilyRequests(active, sessionID, token)
      if (revision === formReadRevision && retryableFormRead(forms)) scheduleFormRead(active, sessionID, token, 0, failure === forms ? describeOutcome(forms, "Session state") : undefined)
    } finally {
      requestReads.delete(requestsDuringRead)
    }
  }

  const resetCapturedRefresh = () => {
    cancelCapturedRefresh?.()
    cancelCapturedRefresh = undefined
    capturedRead?.controller.abort()
    capturedRead = undefined
    capturedRefreshQueued = false
    lastCapturedRead = -Infinity
  }

  let reviewRead: { readonly owner: RemoteTransport; readonly sessionID: string; readonly token: number; retired: Set<string>; again: boolean } | undefined
  const loadReview = async (owner: RemoteTransport, sessionID: string, token: number): Promise<void> => {
    if (reviewRead?.owner === owner && reviewRead.sessionID === sessionID && reviewRead.token === token) {
      reviewRead.again = true
      return
    }
    const read = { owner, sessionID, token, retired: new Set<string>(), again: false }
    reviewRead = read
    try {
      const outcome = await owner.request("session.review.list", { sessionID, signal: selectionReads.signal })
      if (reviewRead !== read || token !== selectionToken || !isCurrentConnection(owner) || container.state.view?.id !== sessionID) return
      const items = outcome.status === "ok" ? readReviewItems(outcome.value)?.filter(item => !read.retired.has(`review_${item.itemID}`)) : undefined
      setState({ view: { ...container.state.view, review: items === undefined
        ? { status: "error", items: container.state.view.review?.items ?? [] }
        : { status: "ready", items } } })
    } finally {
      if (reviewRead === read) {
        reviewRead = undefined
        if (read.again && token === selectionToken && isCurrentConnection(owner)) void loadReview(owner, sessionID, token)
      }
    }
  }

  const loadCapturedChanges = async (owner: RemoteTransport, sessionID: string, token: number) => {
    if (capturedUnsupported) return
    if (capturedRead?.owner === owner && capturedRead.sessionID === sessionID && capturedRead.token === token) {
      capturedRefreshQueued = true
      return
    }
    capturedRead?.controller.abort()
    const read = { owner, sessionID, token, controller: new AbortController() }
    capturedRead = read
    const groups = [] as NonNullable<SessionView["capturedChanges"]>[number][]
    const seen = new Set<string>()
    let cursor: string | undefined
    try {
      for (;;) {
        const outcome = await owner.request("session.capturedChanges.list", { sessionID, ...(cursor === undefined ? {} : { input: { cursor } }), signal: read.controller.signal })
        if (capturedRead !== read || token !== selectionToken || !isCurrentConnection(owner) || container.state.activeSessionID !== sessionID) return
        if (outcome.status === "failed" && outcome.error.code === "unknown_operation") capturedUnsupported = true
        const page = outcome.status === "ok" ? readCapturedChangesPage(outcome.value) : undefined
        if (page === undefined) {
          if (capturedUnsupported) setState({ view: container.state.view?.id === sessionID ? { ...container.state.view, capturedChanges: undefined } : container.state.view })
          return
        }
        groups.push(...page.data)
        cursor = page.cursor?.next
        if (cursor === undefined || seen.has(cursor)) break
        seen.add(cursor)
      }
      if (cursor !== undefined || container.state.view?.id !== sessionID) return
      setState({ view: { ...container.state.view, capturedChanges: groups } })
    } finally {
      if (capturedRead === read) {
        capturedRead = undefined
        lastCapturedRead = now()
        if (capturedRefreshQueued) {
          capturedRefreshQueued = false
          scheduleCapturedRefresh()
        }
      }
    }
  }

  const scheduleCapturedRefresh = () => {
    if (capturedUnsupported || transport === undefined || container.state.activeSessionID === undefined) return
    if (capturedRead !== undefined) {
      capturedRefreshQueued = true
      return
    }
    if (cancelCapturedRefresh) return
    const owner = transport
    const sessionID = container.state.activeSessionID
    const token = selectionToken
    cancelCapturedRefresh = schedule(() => {
      cancelCapturedRefresh = undefined
      if (isCurrentConnection(owner) && token === selectionToken && container.state.activeSessionID === sessionID) void loadCapturedChanges(owner, sessionID, token)
    }, Math.max(0, 10_000 - (now() - lastCapturedRead)))
  }

  /**
   * Reads one explicit page of a shell's captured output for the session that owns it.
   * One call reads one page; a mounted live shell section re-polls on its interval, so a
   * running command whose tail is an incomplete character is reported as stalled until a
   * later poll can advance. A page is applied only while the selection that opened the
   * read still owns the view, so a late page cannot land on another session or connection.
   */
  const loadShellOutputPage = async (shellID: string) => {
    const sessionID = container.state.activeSessionID
    const view = container.state.view
    if (sessionID === undefined || view === undefined) return
    const token = selectionToken
    if (shellOutputFetchFor(view, shellID)?.state === "loading") return
    const from = shellOutputFor(view, shellID)?.cursor ?? 0
    setState({ view: withShellOutputFetch(view, shellID, { state: "loading" }) })
    const active = transport
    if (active === undefined) {
      setState({ view: withShellOutputFetch(view, shellID, { state: "error", message: notConnectedPage }) })
      return
    }
    const outcome = await active.request("shell.output", {
      sessionID,
      input: { id: shellID, cursor: from, limit: shellOutputPageLimit },
    })
    if (token !== selectionToken || container.state.activeSessionID !== sessionID) return
    const current = container.state.view
    if (current === undefined) return
    if (outcome.status !== "ok") {
      setState({ view: withShellOutputFetch(current, shellID, { state: "error", message: describeOutcome(outcome, "Terminal output") }) })
      return
    }
    const page = readShellOutputPage(outcome.value)
    if (page === undefined) {
      setState({ view: withShellOutputFetch(current, shellID, { state: "error", message: unreadablePage }) })
      return
    }
    // A settled page that added nothing while the device still holds bytes is a held
    // incomplete character. It is a state for the user to retry, never a reason to loop.
    const fetch: ShellOutputFetch =
      page.cursor <= from && page.cursor < page.size ? { state: "stalled" } : { state: "idle" }
    setState({ view: withShellOutputPage(current, shellID, page, from, fetch) })
  }

  /**
   * Reads the canonical synchronization snapshot for one session. The returned
   * outcome is meaningful only to the caller's ownership guard, which reports a
   * failure or applies the snapshot after verifying that the selection that opened
   * this read still owns the view.
   */
  const readSnapshotPayload = async (owner: RemoteTransport, sessionID: string, signal: AbortSignal, input: HistoryPlace & { readonly knownHead?: string }): Promise<RemoteRequestOutcome> => {
    const token = selectionToken
    const owns = () => !signal.aborted && token === selectionToken && isCurrentConnection(owner) && sessionID === container.state.activeSessionID
    const beside = input.after !== undefined || input.around !== undefined || input.oldest === true || input.search !== undefined
    const current = owner.hasMatchingContract()
    const priorDepth = input.before === undefined && !beside && current ? segmentDepth : 1
    const limits = current ? { maxBytes: historyPageBytes, maxRowBytes: historyRowBytes } : {}
    const oversized: unknown[] = []
    const pages = new Map<string, TranscriptPage>()
    const ordered: Record<string, unknown>[][] = []
    let head: Awaited<ReturnType<typeof materializePage>>
    let before = input.before
    let received = 0
    for (;;) {
      const key = before ?? ""
      if (!owns()) return { status: "unavailable", reason: "cancelled" }
      if (pages.has(key)) return { status: "ok", value: undefined }
      const previous = beside ? undefined : segmentPages.get(key) ?? (head ? Array.from(segmentPages.values())[pages.size] : undefined)
      const outcome = await owner.request("session.snapshot", { sessionID, signal, input: { limit: historyPageSize, ...limits,
        ...(before === undefined || input.search !== undefined ? input : { before }), ...(globalThis.crypto?.subtle ? { transcript: inventory(previous) } : {}) } })
      if (outcome.status !== "ok") return outcome
      const value = typeof outcome.value === "object" && outcome.value !== null ? Reflect.get(outcome.value, "data") : undefined
      if (typeof value !== "object" || value === null || !("transcript" in value)) return { status: "ok", value: head === undefined ? value : undefined }
      const result = await materializePage(value, sessionID, previous).catch(() => undefined)
      if (!owns()) return { status: "unavailable", reason: "cancelled" }
      if (!result) return { status: "ok", value: undefined }
      if (head && (result.page.sourceEpoch !== head.page.sourceEpoch || result.sequence !== head.sequence)) break
      if (head && received + result.page.size > historyCacheBytes) break
      head ??= result
      received += result.page.size
      ordered.push(result.value.messages)
      const named: unknown = Reflect.get(value, "oversized")
      if (Array.isArray(named)) oversized.push(...named)
      pages.set(key, result.page)
      before = Reflect.get(value, "before")
      if (!before || pages.size >= priorDepth) break
    }
    if (!head) return { status: "ok", value: undefined }
    const messages = ordered.reverse().flat()
    if (new Set(messages.map((message) => message.id)).size !== messages.length) return { status: "ok", value: undefined }
    const value = { ...head.value, before, messages, ...(oversized.length === 0 ? {} : { oversized }) }
    assembled.set(value, pages)
    return { status: "ok", value }
  }

  const readHead = (owner: RemoteTransport, owned: HydrationWindow, validator?: HeadValidator) =>
    readSnapshotPayload(owner, owned.sessionID, owned.controller.signal, conditionalHeadSupported ? { knownHead: validator?.token ?? "" } : {})

  const settleHead = async (owner: RemoteTransport, owned: HydrationWindow, pending: Promise<RemoteRequestOutcome>) => {
    const outcome = await pending
    const validator = owned.validator
    if (hydration !== owned || !owned.owns() || owned.overflow || outcome.status !== "ok" || validator === undefined ||
      typeof outcome.value !== "object" || outcome.value === null || Reflect.get(outcome.value, "headUnchanged") !== true)
      return { outcome, validator }
    const matched = readSnapshot(outcome.value)
    if (matched === undefined || matched.sessionID !== owned.sessionID || matched.headToken !== undefined && matched.headToken !== validator.token ||
      ownsHeadValidator(validator) && matched.sourceEpoch === validator.sourceEpoch && (matched.watermark ?? -1) >= (container.state.view?.watermark ?? 0))
      return { outcome, validator }
    headValidator = undefined
    return { outcome: await readHead(owner, owned), validator: undefined }
  }

  const sessionGone = (outcome: RemoteRequestOutcome | undefined, sessionID: string) =>
    outcome?.status === "failed" && outcome.error.code === "not_found" && !outcome.error.message.startsWith("History exceeds") && container.state.live?.sessionID === sessionID && container.state.live.verified

  const leaveRemovedSession = (id: string) => {
    if (container.state.activeSessionID !== id) return
    selectionToken += 1
    selectionReads.abort()
    selectionReads = new AbortController()
    cancelSnapshotWork()
    clearSubscriptionResubscribe()
    stopTeamReads(true)
    stopFormRead()
    resetCapturedRefresh()
    resetSessionUsage()
    clearImageSources()
    if (activeUpload) cancelUpload("The Session was removed. Attachments were not sent.")
    if (transport) releaseSubscription(transport, id)
    oversizedReads.forEach(controller => controller.abort())
    oversizedReads.clear()
    resetSubscriptionLossRetries(transport)
    resetTaskCosts()
    discardBatch()
    reader = undefined
    reconcilingSession = undefined
    selectionReadyToken = undefined
    selectionFailedToken = undefined
    setState({ sessionUsage: undefined, activeSessionID: undefined, closedSessionID: id, selectedSessionInfo: undefined, view: undefined, live: undefined,
      history: undefined, todos: undefined, team: undefined, familyActivity: undefined, teamCues: [], interaction: undefined })
    syncInteraction()
  }

  const removalFamily = (id: string, known?: ReadonlySet<string>) => {
    const ids = new Set([id, ...(known ?? [])])
    const state = container.state
    const children = new Map<string, Set<string>>()
    const link = (child: string, parent?: string) => {
      if (!parent || parent === child) return
      const set = children.get(parent) ?? new Set<string>()
      set.add(child)
      children.set(parent, set)
    }
    for (const row of [...state.sessions, ...(state.carouselSessions ?? []), ...sessionPages.flatMap(page => page.rows), state.selectedSessionInfo]) {
      if (row) link(row.id, row.parentID)
    }
    for (const row of state.team?.tasks ?? []) link(row.sessionID, row.parentID)
    for (const row of state.familyActivity?.members ?? []) link(row.sessionID, state.familyActivity?.rootID)
    for (const row of state.team?.sideChats ?? []) link(row.id, state.team?.rootID)
    for (const parent of ids) for (const child of children.get(parent) ?? []) ids.add(child)
    return ids
  }

  const retireRemovedSession = (sessionID: string) => {
    const family = removalFamily(sessionID, removing.get(sessionID))
    const keep = (row: SessionInfoView) => !family.has(row.id)
    for (const id of family) {
      recordDeletedSession(transport, id)
      removing.delete(id)
      purgeAnswers(container.state.activeDeviceID, id)
      if (openRootInfo?.id === id) openRootInfo = undefined
      if (openRootReconcile?.sessionID === id) cancelOpenRootReconcile()
      notificationTitles.delete(id)
      retireNoticeTitle(id)
      delivery.updateSessionTitle(id, undefined)
      if (sessionListAnchor === id) sessionListAnchor = undefined
    }
    for (const [key, progress] of sends) {
      if (progress.deviceID !== container.state.activeDeviceID || !family.has(progress.mutation.sessionID)) continue
      progress.cancelRetry?.()
      sends.delete(key)
    }
    drainNoticeTitles()
    sessionPages = sessionPages.map(page => ({ ...page, rows: page.rows.filter(keep) }))
    const state = container.state
    const keepEntry = ([id]: [string, unknown]) => !family.has(id)
    const active = state.activeSessionID
    const team = state.team
    const familyActivity = state.familyActivity
    if (openedTeamShell && family.has(openedTeamShell.ownerID)) openedTeamShell = undefined
    batch(() => {
      setState({
        hiddenSessionIDs: hiddenSessionIDs(),
        deletedSessionIDs: Array.from(deletedSessionIDs),
        sessions: state.sessions.filter(keep), advertised: state.advertised.filter(id => !family.has(id)),
        carouselSessions: state.carouselSessions?.filter(keep),
        drafts: Object.fromEntries(Object.entries(state.drafts).filter(keepEntry)),
        queuedPromptDrafts: Object.fromEntries(Object.entries(state.queuedPromptDrafts ?? {}).filter(keepEntry)),
        justSent: Object.fromEntries(Object.entries(state.justSent ?? {}).filter(keepEntry)),
        mutations: state.mutations.filter(item => !family.has(item.sessionID)),
        mutationToasts: state.mutationToasts?.filter(item => !family.has(item.sessionID)),
        team: team && !family.has(team.rootID) ? { ...team, tasks: team.tasks.filter(task => !family.has(task.sessionID)),
          shells: team.shells.filter(shell => !family.has(shell.ownerID)), sideChats: team.sideChats.filter(row => !family.has(row.id)) } : undefined,
        teamCues: state.teamCues.filter(cue => !family.has(cue.childID)),
        familyActivity: familyActivity && !family.has(familyActivity.rootID) ? { ...familyActivity,
          members: familyActivity.members.filter(member => !family.has(member.sessionID)) } : undefined,
        confirmedModelSwitches: Object.fromEntries(Object.entries(state.confirmedModelSwitches ?? {}).filter(keepEntry)),
        dismissedPredictions: state.dismissedPredictions.filter(item => !family.has(item.sessionID)),
        promptDraftFocus: state.promptDraftFocus && !family.has(state.promptDraftFocus.sessionID) ? state.promptDraftFocus : undefined,
        notifications: delivery.entries(),
      })
      if (active && family.has(active)) leaveRemovedSession(active)
    })
    invalidateSessionInventoryQueries()
    if (transport) invalidateCoordination(transport)
  }

  const loadScenarios = async (messageID?: string) => {
    const owner = transport
    const sessionID = container.state.activeSessionID
    const token = selectionToken
    if (owner === undefined || sessionID === undefined) return
    const signal = selectionReads.signal
    const current = () => !signal.aborted && token === selectionToken && isCurrentConnection(owner) && container.state.activeSessionID === sessionID
    const read = () => owner.request("session.scenario.list", { sessionID, signal, input: messageID === undefined ? {} : { messageID }, timeoutMs: 5_000 }).catch(() => undefined)
    const first = await read()
    if (!current()) return
    const outcome = first?.status === "failed" && first.error.code === "timeout" ? await read() : first
    const view = container.state.view
    if (!current() || view?.id !== sessionID) return
    if (outcome?.status !== "ok") {
      if (outcome?.status === "failed" && outcome.error.code === "timeout" && !container.state.notice) {
        setState({ notice: `${describeOutcome(outcome, "Saved scenarios")} Reopen the session to try again.` })
      }
      return
    }
    setState({ view: { ...view, scenarios: replaceScenarios(view.scenarios, readScenarioList(outcome.value)) } })
  }

  const changeScenario = async (key: ScenarioKey, action: ScenarioAction, input: Record<string, unknown>): Promise<ScenarioOutcome> => {
    const owner = transport
    const sessionID = container.state.activeSessionID
    const token = selectionToken
    if (owner === undefined || sessionID === undefined) return "offline"
    const scenarioID = typeof input.scenarioID === "string" ? input.scenarioID : newScenarioID()
    const outcome = await owner.request("session.scenario.save", { sessionID, input: { messageID: key.messageID, part: key.part, blockID: key.blockID, action, ...input, scenarioID } })
    if (token !== selectionToken || !isCurrentConnection(owner) || container.state.activeSessionID !== sessionID) return "stale"
    const result = scenarioOutcome(outcome)
    if (result === "conflict" || result === "unknown") void loadScenarios(key.messageID)
    if (outcome.status !== "ok") return result
    const ack = readScenarioAck(outcome.value)
    const view = container.state.view
    if (ack === undefined || ack.entry.id !== scenarioID || ack.entry.action !== action) {
      void loadScenarios(key.messageID)
      return "unknown"
    }
    if (view === undefined || view.id !== sessionID) return "stale"
    setState({ view: { ...view, scenarios: applyScenarioEntry(view.scenarios, key, ack.entry, ack.head, ack.current) } })
    return result
  }

  const scenarioHead = (key: ScenarioKey) => container.state.view?.scenarios?.[scenarioKey(key)]?.head ?? 0

  const readNewestCompactions = async (): Promise<boolean> => {
    const owner = transport
    const token = selectionToken
    const sessionID = container.state.activeSessionID
    if (!owner || sessionID === undefined) return false
    const read = { token, live: [] as { readonly event: unknown; readonly at: number }[] }
    compactionRead = read
    try {
      const outcome = await owner.request("session.compaction.list", { sessionID, signal: selectionReads.signal, timeoutMs: 5_000,
        ...(owner.hasMatchingContract() ? { input: { limit: RemoteLimits.maxCompactionHistory, original: true } } : {}) }).catch(() => undefined)
      if (token !== selectionToken || compactionRead !== read || container.state.activeSessionID !== sessionID || outcome?.status !== "ok" || container.state.view === undefined) return false
      const value = outcome.value
      const loaded = readCompactionHistory(typeof value === "object" && value !== null ? Reflect.get(value, "data") : undefined)
      if (loaded === undefined) return false
      const current = read.live.reduce<SessionView>((view, item) => applySessionEvent(view, item.event, item.at),
        { ...createSessionView(sessionID), compactionHistory: loaded })
      setState({ view: { ...container.state.view, compactionHistory: current.compactionHistory } })
      return true
    } finally { if (compactionRead === read) compactionRead = undefined }
  }

  const loadCompactions = async () => {
    if (!transport || container.state.activeSessionID === undefined || compactionAttemptedToken === selectionToken || container.state.view?.watermark === undefined) return
    compactionAttemptedToken = selectionToken
    await readNewestCompactions()
  }

  /** Shows the page before or after the shown one. The newest page stays loaded and keeps receiving live entries. */
  const stepCompactions = async (step: "older" | "newer") => {
    const owner = transport
    const token = selectionToken
    const sessionID = container.state.activeSessionID
    const started = container.state.view
    const browse: CompactionBrowseView = started?.compactionBrowse ?? { places: [] }
    if (!owner || sessionID === undefined || started?.compactionHistory === undefined || browse.read === "loading") return
    const current = () => token === selectionToken && container.state.activeSessionID === sessionID
    const show = (next: CompactionBrowseView | undefined) => {
      const view = container.state.view
      if (!current() || view === undefined) return
      const { compactionBrowse: _browse, ...rest } = view
      setState({ view: next === undefined ? rest : { ...rest, compactionBrowse: next } })
    }
    if (step === "newer" && browse.places.length < 2) return show(undefined)
    const { read: _read, retry: _retry, ...shown } = browse
    if (shown.page === undefined && started.compactionHistory.moved) {
      show({ ...shown, read: "loading" })
      if (!await readNewestCompactions()) return show({ ...shown, read: "failed", retry: step })
      if (!current()) return
    }
    const before = step === "newer" ? shown.places.at(-2) : (shown.page ?? container.state.view?.compactionHistory)?.older
    if (before === undefined) return show(shown.page === undefined ? undefined : shown)
    show({ ...shown, read: "loading" })
    const outcome = await owner.request("session.compaction.list", { sessionID, signal: selectionReads.signal, timeoutMs: 5_000,
      input: { before, limit: RemoteLimits.maxCompactionHistory } }).catch(() => undefined)
    if (!current()) return
    if (outcome?.status === "failed" && outcome.error.code === "invalid_message") {
      const view = container.state.view
      if (view?.compactionHistory === undefined) return
      setState({ view: { ...view, compactionHistory: { ...view.compactionHistory, moved: true }, compactionBrowse: { places: [], read: "loading" } } })
      return show(await readNewestCompactions() ? undefined : { places: [], read: "failed", retry: "older" })
    }
    const value = outcome?.status === "ok" ? outcome.value : undefined
    const page = readCompactionHistory(typeof value === "object" && value !== null ? Reflect.get(value, "data") : undefined, before)
    show(page === undefined ? { ...shown, read: "failed", retry: step }
      : { places: step === "newer" ? shown.places.slice(0, -1) : [...shown.places, before], page })
  }

  const historyFailure = (outcome: Exclude<RemoteRequestOutcome, { status: "ok" }>) =>
    outcome.status === "failed" && (outcome.error.code === "invalid_message" || outcome.error.code === "unknown_operation")
      ? "Update the connected device to read windowed Session history."
      : describeOutcome(outcome, "Session history")

  /** Reads one page next to the reader's rows and reads it again while newer changes have overtaken it. */
  const readHistoryPage = async (stream: LiveStream, controller: AbortController, input: HistoryPlace): Promise<
    { readonly page: SessionSnapshot; readonly messages: readonly RemoteMessageView[]; readonly value: unknown } | { readonly error: string; readonly gone?: true } | undefined> => {
    const sourceEpoch = container.state.view?.sourceEpoch
    const owns = () => !controller.signal.aborted && ownsStream(stream) && container.state.view?.sourceEpoch === sourceEpoch
    for (let attempt = 0; attempt < 4; attempt += 1) {
      const applied = snapshotsApplied
      const outcome = await readSnapshotPayload(stream.owner, stream.sessionID, controller.signal, input)
      if (!owns()) return undefined
      if (outcome.status !== "ok") return { error: historyFailure(outcome), ...(outcome.status === "failed" && (outcome.error.code === "not_found" || outcome.error.code === "invalid_message") ? { gone: true as const } : {}) }
      const page = projectedSnapshot(outcome.value)
      if (page === undefined || page.headUnchanged || page.watermark === undefined || input.before !== undefined && page.before === input.before || input.after !== undefined && page.after === input.after ||
        page.sessionID !== undefined && page.sessionID !== stream.sessionID || page.watermarkSessionID !== undefined && page.watermarkSessionID !== stream.sessionID ||
        sourceEpoch === undefined || page.sourceEpoch !== sourceEpoch) return { error: "The older history page was not readable." }
      if (applied !== snapshotsApplied) continue
      const messages = historyChanges.settle(page.messages, page.watermark, new Set(container.state.view?.messages.map((message) => message.id)))
      if (messages !== undefined) return { page, messages, value: outcome.value }
    }
    return { error: "The history kept changing while it was read." }
  }

  const historyEdges = () => {
    const history = container.state.history
    return { ...(history?.before === undefined ? {} : { before: history.before }), ...(history?.gap === undefined ? {} : { gap: history.gap }) }
  }

  const loadOlderMessages = async () => {
    const sessionID = container.state.activeSessionID
    const before = container.state.history?.before
    const owner = transport
    if (sessionID && owner && !before && container.state.history?.status === "error") return resyncSelected()
    if (!sessionID || !before || !owner || container.state.history?.status === "loading") return
    const stream = liveStream(owner, sessionID, selectionToken)
    if (stream === undefined || !ownsStream(stream)) return
    const controller = new AbortController()
    historyRead?.abort()
    historyRead = controller
    reader ??= container.state.view?.messages[0]?.id
    setState({ history: { status: "loading", ...historyEdges() } })
    const read = await readHistoryPage(stream, controller, { before })
    if (historyRead === controller) historyRead = undefined
    const { view, history } = container.state
    if (read === undefined || view === undefined || history?.status !== "loading") return settleHistory()
    if (history.before !== before) {
      setState({ history: { status: "idle", ...historyEdges() } })
      return
    }
    if ("error" in read) {
      setState({ history: { status: "error", ...historyEdges(), error: read.error } })
      return
    }
    const resident = new Set(view.messages.map((message) => message.id))
    const added = keepParts(read.messages.filter((message) => !resident.has(message.id)))
    if (!stream.owner.hasMatchingContract()) {
      const below = view.messages.find((message) => olderPages.get(message.id)?.before === before)?.id
      rememberOlderPage(added, read.page.before, before, below)
    }
    const messages = withCurrentCompactions([...added, ...view.messages])
    pagedHistory = true
    const nextBefore = read.page.before
    const validator = headValidator !== undefined && read.page.watermark === view.watermark && messages.length === read.page.messages.length + view.messages.length &&
      !read.page.messages.some((message) => message.kind === "oversized" && message.state !== "parts")
      ? { ...headValidator, before: nextBefore } : undefined
    rememberPages(read.value, true)
    for (const message of added) historyRows.add(message.id)
    const gap = history.gap
    const grown = { ...view, messages, contextHistory: boundContextHistory([...read.page.contextHistory ?? [], ...view.contextHistory ?? []]) }
    const held = withinLimits(grown, { status: "idle", ...(nextBefore === undefined ? {} : { before: nextBefore }), ...(gap === undefined ? {} : { gap }) })
    setState({ view: held.view, ...(held.history === undefined ? {} : { history: held.history }) }, held.view === grown ? validator : undefined)
  }

  const loadNewerMessages = async () => {
    const sessionID = container.state.activeSessionID
    const after = container.state.history?.gap?.after
    const owner = transport
    if (!sessionID || !after || !owner || newerRead !== undefined || container.state.history?.status === "loading") return
    const stream = liveStream(owner, sessionID, selectionToken)
    if (stream === undefined || !ownsStream(stream)) return
    const controller = new AbortController()
    newerRead = controller
    const read = owner.hasMatchingContract() ? await readHistoryPage(stream, controller, { after }) : await readFollowingPage(stream, controller, after)
    if (newerRead === controller) newerRead = undefined
    const view = container.state.view
    const history = container.state.history
    if (read === undefined || view === undefined || history?.gap?.after !== after) return
    if ("error" in read) {
      if (read.gone) reader = undefined
      const held = withinLimits(view, { ...history, gap: { after, failed: true } })
      setState({ view: held.view, ...(held.history === undefined ? {} : { history: held.history }) })
      return
    }
    joinReader(view, history, view.messages.slice(0, view.messages.findIndex((message) => message.id === after) + 1), read)
  }

  const openHistoryAt = async (messageID?: string): Promise<boolean> => {
    const shown = container.state.view
    const sessionID = container.state.activeSessionID
    const owner = transport
    if (shown === undefined || !sessionID || shown.id !== sessionID) return false
    cancelJump()
    if (messageID === undefined ? container.state.history?.before === undefined && container.state.history?.status !== "error" : shown.messages.some((message) => message.id === messageID)) return true
    if (owner?.hasMatchingContract() !== true) return false
    const stream = liveStream(owner, sessionID, selectionToken)
    if (stream === undefined || !ownsStream(stream)) return false
    const controller = beginJump()
    const read = await readHistoryPage(stream, controller, messageID === undefined ? { oldest: true } : { around: messageID })
    if (!endJump(controller) || read === undefined || "error" in read || messageID === undefined && read.page.before !== undefined) return false
    return land(read, messageID ?? read.messages[0]?.id)
  }

  const beginJump = () => {
    const controller = new AbortController()
    historyRead?.abort()
    newerRead?.abort()
    newerRead = undefined
    historyRead = controller
    jump = controller
    setState({ history: { status: "loading", ...historyEdges() } })
    return controller
  }

  /** Whether the jump still belongs to the person's last choice. */
  const endJump = (controller: AbortController) => {
    const owned = jump === controller
    if (owned) jump = undefined
    if (historyRead === controller) historyRead = undefined
    settleHistory()
    return owned
  }

  /** Moves the reader to `target` on a page that was read for it. */
  const land = (read: { readonly page: SessionSnapshot; readonly messages: readonly RemoteMessageView[] }, target: string | undefined) => {
    const { view, history } = container.state
    if (view === undefined || target === undefined || !read.messages.some((message) => message.id === target)) return false
    reader = target
    if (!view.messages.some((message) => message.id === target)) joinReader(view, { ...history, status: "idle" }, [], read)
    return container.state.view?.messages.some((message) => message.id === target) === true
  }

  const findInHistory = async (query: string, before?: string): Promise<HistoryFind | undefined> => {
    const search = query.trim()
    const sessionID = container.state.activeSessionID
    const owner = transport
    if (search === "" || !sessionID || container.state.view?.id !== sessionID) return undefined
    cancelJump()
    if (owner === undefined) return { status: "stopped", error: "The device is not connected." }
    const stream = liveStream(owner, sessionID, selectionToken)
    if (stream === undefined || !ownsStream(stream)) return { status: "stopped", error: "The device is not connected." }
    if (!owner.hasMatchingContract()) return { status: "unsupported" }
    const controller = beginJump()
    for (let cursor = before; ;) {
      const read = await readHistoryPage(stream, controller, { search, ...(cursor === undefined ? {} : { before: cursor }) })
      const found: unknown = read === undefined || "error" in read ? undefined : Reflect.get(Object(read.value), "found")
      if (jump === controller && read !== undefined && !("error" in read) && found === undefined && read.page.before !== undefined) {
        cursor = read.page.before
        continue
      }
      if (read === undefined || "error" in read || typeof found !== "string") {
        if (!endJump(controller) || read === undefined) return undefined
        return "error" in read ? { status: "stopped", error: read.error } : { status: "none" }
      }
      const target = read.messages.find(item => item.id === found)
      const shown = container.state.view?.messages.find(item => item.id === found)
      if (!messageReader(shown ?? target)) {
        if (!endJump(controller)) return undefined
        return land(read, found) ? { status: "found", id: found } : { status: "stopped", error: "The match could not be loaded." }
      }
      const deviceID = container.state.activeDeviceID
      const snapshot = snapshotsApplied
      if (!deviceID || jump !== controller || !target) {
        if (!endJump(controller)) return undefined
        return { status: "stopped", error: "The original message could not be found." }
      }
      const result = await requestMessage(owner, deviceID, sessionID, found, controller.signal, 0, search)
      if (!endJump(controller) || !ownsStream(stream)) return undefined
      if (result.status !== "ok") return { status: "stopped", error: describeOutcome(result, "Original message") }
      const value = result.value
      const data = typeof value === "object" && value ? readProjectedMessage(Reflect.get(value, "data")) : undefined
      const part = typeof value === "object" && value ? readMessagePart(Reflect.get(value, "slice"), 0, true) : undefined
      const unchanged = snapshot === snapshotsApplied && read.page.sourceEpoch === container.state.view?.sourceEpoch &&
        historyChanges.settle([target], read.page.watermark!, new Set())?.length === 1 && shown === container.state.view?.messages.find(item => item.id === found)
      if (!unchanged || data?.id !== found || !part?.match || !land(read, found)) return { status: "stopped", error: "The message changed or the match could not be read." }
      oversizedReads.get(found)?.abort()
      oversizedReads.delete(found)
      replaceOriginal(found, entry => ({ kind: "oversized", id: entry.id, state: "parts", projected: true, part }))
      return { status: "found", id: found }
    }
  }

  /** Puts a page between the reader's rows and the newest ones and closes the gap when they meet. */
  const joinReader = (view: SessionView, history: NonNullable<RemoteStoreState["history"]>, above: readonly RemoteMessageView[],
    read: { readonly page: SessionSnapshot; readonly messages: readonly RemoteMessageView[] }) => {
    const hole = view.messages.findIndex((message) => message.id === history.gap?.after)
    const live = view.messages.slice(hole + 1)
    const newest = new Set(live.map((message) => message.id))
    const known = new Set(above.map((message) => message.id))
    const met = read.page.after === undefined || read.page.messages.some((message) => newest.has(message.id))
    const upper = [...above, ...keepParts(read.messages.filter((message) => !newest.has(message.id) && !known.has(message.id)), view.messages)]
    const gap = met ? undefined : lastEdge(upper, edges())
    for (const message of upper) historyRows.add(message.id)
    const before = above.length === 0 ? read.page.before : history.before
    const held = withinLimits({ ...view, messages: withCurrentCompactions([...upper, ...live]) },
      { status: history.status === "loading" ? "loading" : "idle", ...(before === undefined ? {} : { before }), ...(gap === undefined ? {} : { gap: { after: gap } }) })
    setState({ view: held.view, ...(held.history === undefined ? {} : { history: held.history }) })
  }

  /** Reads the reader's rows again after a snapshot that did not reach them; events may have been missed. */
  const refreshReader = async (stream: LiveStream) => {
    const at = reader
    const kept = container.state.view?.messages.find((message) => message.id === at)
    if (at === undefined || kept === undefined || newerRead !== undefined || !ownsStream(stream)) return
    const controller = new AbortController()
    newerRead = controller
    const read = stream.owner.hasMatchingContract() ? await readHistoryPage(stream, controller, { around: at }) : await readOwnPage(stream, controller, at)
    if (newerRead === controller) newerRead = undefined
    if (reader !== at) {
      if (reader !== undefined && !controller.signal.aborted) void refreshReader(stream)
      return
    }
    const view = container.state.view
    const history = container.state.history
    if (read === undefined || view === undefined || history === undefined || history.status === "loading" || !view.messages.some((message) => message.id === at)) return
    if ("error" in read || !read.messages.some((message) => message.id === at)) {
      reader = undefined
      const held = withinLimits(view, history)
      setState({ view: held.view, ...(held.history === undefined ? {} : { history: held.history }) })
      return
    }
    if (history.gap !== undefined) return joinReader(view, history, [], read)
    const fresh = new Set(read.page.messages.map((message) => message.id))
    const meeting = view.messages.findLastIndex((message) => fresh.has(message.id))
    const rest = view.messages.slice(meeting + 1)
    const held = withinLimits({ ...view, messages: withCurrentCompactions([...keepParts(read.messages, view.messages), ...rest]) },
      { status: "idle", ...(read.page.before === undefined ? {} : { before: read.page.before }) })
    setState({ view: held.view, ...(held.history === undefined ? {} : { history: held.history }) })
  }

  /** Ends a "loading" that no read owns any more. */
  const settleHistory = () => {
    if (historyRead === undefined && container.state.history?.status === "loading") setState({ history: { status: "idle", ...historyEdges() } })
  }

  const cancelJump = () => {
    if (jump === undefined) return
    jump.abort()
    if (historyRead === jump) historyRead = undefined
    jump = undefined
    settleHistory()
  }

  const rememberOlderPage = (rows: readonly RemoteMessageView[], before?: string, request?: string, below?: string) => {
    const [first, last] = [rows[0], rows.at(-1)]
    if (first === undefined || last === undefined) return
    olderPages.set(first.id, { ...(before === undefined ? {} : { before }), ...(request === undefined ? {} : { request }) })
    if (below !== undefined) followingPages.set(last.id, below)
  }

  /** The page after `after` from a device that only reads upwards. From the newest page it may have to search. */
  const readFollowingPage = async (stream: LiveStream, controller: AbortController, after: string): ReturnType<typeof readHistoryPage> => {
    const first = followingPages.get(after)
    let request = first === undefined ? undefined : olderPages.get(first)?.request
    let below: string | undefined
    for (let page = 0; first !== undefined && page < historySearchPages; page += 1) {
      const read = await readHistoryPage(stream, controller, request === undefined ? {} : { before: request })
      if (read === undefined || "error" in read) return read
      const start = read.messages.findIndex((message) => message.id === first)
      if (start >= 0) {
        const messages = read.messages.slice(start)
        const last = messages.at(-1)
        rememberOlderPage(messages, olderPages.get(first)?.before, request, below ?? (last === undefined ? undefined : followingPages.get(last.id)))
        return { page: { ...read.page, ...(request === undefined || last === undefined ? {} : { after: last.id }) }, messages, value: read.value }
      }
      rememberOlderPage(read.messages, read.page.before, request, below)
      below = read.messages[0]?.id
      if (read.page.before === undefined) break
      request = read.page.before
    }
    return { error: "The next messages could not be found.", gone: true }
  }

  /** The reader's own page from a device that only reads upwards. */
  const readOwnPage = async (stream: LiveStream, controller: AbortController, at: string): ReturnType<typeof readHistoryPage> => {
    const messages = container.state.view?.messages ?? []
    const first = messages.slice(0, messages.findIndex((message) => message.id === at) + 1).findLast((message) => olderPages.has(message.id))
    const request = first === undefined ? undefined : olderPages.get(first.id)?.request
    if (request === undefined) return undefined
    const read = await readHistoryPage(stream, controller, { before: request })
    const last = read === undefined || "error" in read ? undefined : read.messages.at(-1)
    return read === undefined || "error" in read || last === undefined ? read : { ...read, page: { ...read.page, after: last.id } }
  }

  /** Reads the newest page again when an older device left no cursor to the rows that had to go. */
  const refreshLostHead = () => {
    if (refreshingHead) return
    refreshingHead = true
    queueMicrotask(() => { void resyncSelected().finally(() => { refreshingHead = false }) })
  }

  const followLatest = () => {
    cancelJump()
    readAt(undefined)
  }

  const readAt = (messageID?: string) => {
    if (reader === messageID) return
    reader = messageID
    const view = container.state.view
    if (view === undefined || view.id !== container.state.activeSessionID) return
    const held = withinLimits(view, container.state.history)
    if (held.view !== view || held.history !== container.state.history) setState({ view: held.view, ...(held.history === undefined ? {} : { history: held.history }) })
  }

  const requestMessage = (owner: RemoteTransport, deviceID: string, sessionID: string, messageID: string, signal: AbortSignal, offset?: number, search?: string) =>
    owner.request("session.message", { sessionID,
      input: { messageID, ...(owner.hasMatchingContract() ? { maxBytes: historyRowBytes, limit: messagePart,
        ...(offset === undefined ? {} : { offset }), ...(search === undefined ? {} : { search }) } : {}) },
      httpBulk: { deviceID, fetch: options.fetch }, signal })

  const replaceOriginal = (id: string, replace: (entry: OversizedMessage) => RemoteMessageView) => {
    const view = container.state.view
    if (!view || view.id !== container.state.activeSessionID) return
    const messages = view.messages.map(entry => {
      const reading = entry.id === id ? messageReader(entry) : undefined
      if (!reading) return entry
      const next = replace(reading)
      return entry.kind === "assistant" && next.kind === "oversized" ? { ...entry, shortened: next } : next
    })
    const held = withinLimits({ ...view, messages }, container.state.history)
    setState({ view: held.view, history: held.history })
  }

  const loadOversizedMessage = async (messageID: string, offset?: number) => {
    const sessionID = container.state.activeSessionID
    const deviceID = container.state.activeDeviceID
    const owner = transport
    const token = selectionToken
    const sourceEpoch = container.state.view?.sourceEpoch
    const readerForID = () => messageReader(container.state.view?.messages.find(message => message.id === messageID))
    const shown = readerForID()
    if (!sessionID || !deviceID || !owner || oversizedReads.has(messageID) || !shown) return
    const wanted = Math.max(0, offset ?? shown.wanted ?? shown.part?.offset ?? 0)
    const parted = shown.state === "parts" || shown.part !== undefined || shown.wanted !== undefined || offset !== undefined
    const current = owner.hasMatchingContract()
    const controller = new AbortController()
    oversizedReads.set(messageID, controller)
    const loading: OversizedMessage = { ...shown, state: "loading", failure: undefined, ...(parted ? { wanted } : {}) }
    const owns = () => !controller.signal.aborted && token === selectionToken && isCurrentConnection(owner) && container.state.activeDeviceID === deviceID &&
      container.state.activeSessionID === sessionID && container.state.view?.sourceEpoch === sourceEpoch && readerForID() === loading
    replaceOriginal(messageID, () => loading)
    try {
      const outcome = await requestMessage(owner, deviceID, sessionID, messageID, controller.signal, parted ? wanted : undefined)
      if (!owns()) return
      if (outcome.status !== "ok") {
        if (outcome.status === "failed" && (outcome.error.code === "unknown_operation" || outcome.error.code === "invalid_message"))
          setState({ notice: "Update the connected device to read full Session content." })
        replaceOriginal(messageID, entry => outcome.status === "failed" && outcome.error.code === "not_found" && !entry.projected
          ? { ...entry, state: "pending" } : { ...entry, state: "error", failure: describeOutcome(outcome, "Original message") })
        return
      }
      const value = outcome.value && typeof outcome.value === "object" ? outcome.value : undefined
      const message = value === undefined ? undefined : readProjectedMessage(Reflect.get(value, "data"))
      const preview = message?.kind === "assistant" && message.shortened ? message : undefined
      const slice: unknown = value === undefined ? undefined : Reflect.get(value, "slice")
      const original = message && !preview && slice === undefined && (!current && parted || !parted && shortenRows([message])[0] !== message)
        ? readableText(message) : undefined
      const part = original === undefined ? readMessagePart(slice, wanted) : textPart(original, wanted, messagePart)
      replaceOriginal(messageID, entry => {
        if (message?.id !== messageID) return { ...entry, state: "error" }
        if (preview && !parted) return preview
        if (!part) return parted || slice !== undefined ? { ...entry, state: "error" } : message
        const previous = entry.part
        if (previous && (previous.revision !== part.revision || previous.total !== part.total))
          return { kind: "oversized", id: messageID, projected: true, state: "error", wanted: 0, failure: "This message changed. Read it again from the beginning." }
        const keep = previous?.offset === part.offset && previous.text === part.text && previous.next === part.next
        return { kind: "oversized", id: messageID, projected: true, state: "parts", part: keep ? previous : part }
      })
    } catch {
      if (owns()) replaceOriginal(messageID, entry => ({ ...entry, state: "error" }))
    } finally {
      if (oversizedReads.get(messageID) === controller) oversizedReads.delete(messageID)
    }
  }

  const refreshParts = (messages: readonly RemoteMessageView[]) => messages.forEach((message) => {
    const reading = messageReader(message)
    if (reading && (reading.state === "pending" || reading.state === "loading" || reading.part !== undefined)) void loadOversizedMessage(message.id)
  })

  const reloadSnapshot = async (stream: LiveStream): Promise<"applied" | "refused" | "unavailable"> => {
    if (!ownsStream(stream)) return "unavailable"
    const { owner, sessionID, token } = stream
    const owned = beginHydration(sessionID, () => ownsStream(stream))
    try {
      const { outcome, validator } = await settleHead(owner, owned, readHead(owner, owned, owned.validator))
      if (hydration !== owned || !owned.owns()) return "unavailable"
      if (sessionGone(outcome, sessionID)) {
        retireRemovedSession(sessionID)
        return "unavailable"
      }
      if (outcome.status !== "ok") {
        setState({ notice: historyFailure(outcome), ...liveCause(sessionID, refusalCause("snapshot", outcome)) })
        return "unavailable"
      }
      const applied = applySnapshot(owned, outcome.value, validator)
      if (applied === "invalid") {
        setState({ notice: "The session snapshot was not readable, so the current history is kept.", ...liveCause(sessionID, unreadableSnapshot) })
        return "refused"
      }
      if (applied === "stale") {
        return "refused"
      }
      const view = applied.view
      if (view.sourceEpoch !== container.state.view?.sourceEpoch) {
        for (const read of oversizedReads.values()) read.abort()
        oversizedReads.clear()
      }
      publishHead(owned, { view, ...(container.state.live?.sessionID === sessionID ? { live: { sessionID, status: container.state.live.status, verified: true } } : {}),
        history: applied.history, selectedSessionInfo: applied.selectedSessionInfo ?? container.state.selectedSessionInfo }, applied.validator)
      if (applied.selectedSessionInfo?.id === sessionID && openRootInfo?.id === sessionID &&
        (applied.selectedSessionInfo.archived !== openRootInfo.archived || applied.selectedSessionInfo.removed !== openRootInfo.removed)) {
        applySessionArchiveState(sessionID, applied.selectedSessionInfo.archived, applied.selectedSessionInfo.removed, applied.selectedSessionInfo.removedAt)
      }
      if (view.title !== undefined) syncSessionTitle(sessionID, view.title)
      settleConfirmedSends(sessionID, view.messages)
      if (applied.heldReader) void refreshReader(stream)
      void loadScenarios()
      void loadRecall(stream)
      refreshParts(view.messages)
      if (teamWatching && container.state.team !== undefined) void loadTeam(owner, token, container.state.team.rootID, undefined, "all")
      return "applied"
    } finally {
      endHydration(owned)
    }
  }

  const liveCause = (sessionID: string, cause: LiveCause): Partial<RemoteStoreState> =>
    container.state.live?.sessionID === sessionID ? { live: { ...container.state.live, cause } } : {}

  const listFailure = (outcome: Exclude<RemoteRequestOutcome, { status: "ok" }>, label: string): Partial<RemoteStoreState> => {
    if (isAgentUnavailable(outcome)) return { ...markAgentOffline(), sessionListStatus: "error" }
    return {
      sessionListStatus: container.state.sessionListStatus === "ready" || sessionPages.length > 0 ? "ready" : "error",
      sessionListNotice: describeOutcome(outcome, label),
    }
  }

  const recoveredConnection = (owner: RemoteTransport): Partial<Pick<RemoteStoreState, "connection">> => {
    if (owner.status().kind === "open") {
      answeredBy = owner
      offlineDeviceID = undefined
    }
    return container.state.connection.kind === "offline" || container.state.connection.kind === "error" || container.state.connection.kind === "connecting"
      ? { connection: connectionFor(owner, owner.status(), container.state.activeDeviceID) }
      : {}
  }

  const sortSessions = <T extends SessionInfoView>(rows: readonly T[]) => [...new Map(rows.map((row) => [row.id, row])).values()].sort((left, right) => {
    const groups = ["waiting", "running", "idle"]
    const group = groups.indexOf(sessionActivityGroup(left)) - groups.indexOf(sessionActivityGroup(right))
    if (group !== 0) return group
    const activity = (right.activeAt ?? right.updatedAt) - (left.activeAt ?? left.updatedAt)
    return activity || (left.id < right.id ? -1 : left.id > right.id ? 1 : 0)
  })

  const withOpenRoot = (input: readonly SessionInfoView[], status = container.state.sessionStatus) => {
    const rows = removing.size || deletedSessionIDs.size ? input.filter(row => !hiddenSession(row.id)) : input
    if (container.state.sessionFilter !== "all") return rows.filter((row) => sessionActivityGroup(row) === container.state.sessionFilter && (container.state.sessionFilter !== "idle" || !row.archived))
    if (container.state.sessionQuery.trim() !== "") return rows
    const root = openRootInfo
    const workspace = container.state.sessionGroups.find((group) => group.id === container.state.selectedWorkspaceID)
    if (!root || hiddenSession(root.id) || archiveIntents.get(root.id)?.archived || !isConversationRoot(root) || !workspace || root.archived || root.origin === "dots-unattributed" || root.projectID !== workspace.projectID || root.directory !== workspace.directory || root.workspaceID !== workspace.workspaceID || rows.some((row) => row.id === root.id)) return rows
    return sortSessions([{ ...root, ...(status ? rowStatus(status, root.id) : {}) }, ...rows])
  }

  const invalidateSessionInventoryQueries = () => {
    const scope = currentScope()
    if (scope === undefined) return
    void queryClient.invalidateQueries({ queryKey: remoteKeys.workspaces(scope) }, { cancelRefetch: false })
    void queryClient.invalidateQueries({ queryKey: [...remoteKeys.scope(scope), "project-candidates"] }, { cancelRefetch: false })
  }

  const applySessionArchiveState = (sessionID: string, archived: boolean, removed?: boolean, removedAt?: number) => {
    if (hiddenSession(sessionID)) return
    recordSessionArchiveEdit(sessionID, archived, removed, removedAt)
    const update = <T extends SessionInfoView>(row: T): T =>
      row.id === sessionID ? applySessionArchiveRow(row, archived, removed, removedAt) : row
    sessionPages = sessionPages.map((page) => ({ ...page, rows: page.rows.map(update) }))
    if (openRootInfo?.id === sessionID) openRootInfo = update(openRootInfo)
    const nextSessions = sessionPages.length > 0
      ? withOpenRoot(sortSessions(sessionPages.flatMap((page) => page.rows)))
      : container.state.sessions.map(update)
    const carouselSessions = container.state.carouselSessions?.filter((row) => !(archived && row.id === sessionID)).map(update)
    const currentView = container.state.view
    const nextView = currentView?.id === sessionID
      ? { ...currentView, archived, removed: archived ? (removed === true || currentView.removed === true) : false }
      : undefined
    setState({
      sessions: nextSessions,
      ...(!archived && container.state.closedSessionID === sessionID ? { closedSessionID: undefined } : {}),
      selectedSessionInfo: container.state.selectedSessionInfo ? update(container.state.selectedSessionInfo) : undefined,
      ...(nextView === undefined ? {} : { view: nextView }),
      ...(carouselSessions === undefined ? {} : { carouselSessions }),
    })
    invalidateSessionInventoryQueries()
  }

  const reconcileMissingOpenRoot = async (owner: RemoteTransport, sessionID: string) => {
    if (openRootReconcile?.owner === owner && openRootReconcile.sessionID === sessionID) return
    cancelOpenRootReconcile()
    const controller = new AbortController()
    const read = { owner, sessionID, controller }
    openRootReconcile = read
    const outcome = await owner.request("session.get", { sessionID, signal: controller.signal, timeoutMs: 5_000 }).catch(() => undefined)
    if (openRootReconcile !== read) return
    openRootReconcile = undefined
    if (controller.signal.aborted || !isCurrentConnection(owner) || openRootInfo?.id !== sessionID || openRootInfo.archived) return
    if (outcome?.status === "ok") {
      const resolved = readSessionInfo(typeof outcome.value === "object" && outcome.value !== null ? Reflect.get(outcome.value, "data") : undefined)
      if (resolved?.id !== sessionID) return
      if (resolved.archived) {
        applySessionArchiveState(sessionID, true, resolved.removed, resolved.removedAt)
        return
      }
      openRootInfo = { ...resolved, ...(container.state.sessionStatus === undefined ? {} : rowStatus(container.state.sessionStatus, sessionID)) }
      return
    }
    if (outcome?.status === "failed" && outcome.error.code === "not_found") {
      retireRemovedSession(sessionID)
    }
  }

  const rowStatus = (status: NonNullable<RemoteStoreState["sessionStatus"]>, id: string, failures = true) => ({
    running: status.running.has(id), attention: status.attention.has(id) && !status.failed.has(id) && !status.lost.has(id), lost: status.lost.has(id),
    ...(failures ? { failed: status.failed.has(id) } : {}),
  })

  const publishSessionStatus = (reported: NonNullable<RemoteStoreState["sessionStatus"]>, live = false) => {
    const status = { ...reported, since: new Map([...reported.attention].map((id) => [id, container.state.sessionStatus?.since?.get(id) ?? now()])) }
    const rows = sessionPages.map((page) => ({ ...page, rows: page.rows.map((row) => ({ ...row, ...rowStatus(status, row.id) })) }))
    sessionPages = rows
    const selected = container.state.view
    const parent = container.state.selectedSessionInfo?.id === selected?.id ? container.state.selectedSessionInfo?.parentID : undefined
    const view = selected?.executionObserved === "restarted" && live
      ? { ...selected, executionObserved: undefined }
      : selected && reconcileSessionStatus(selected, status, parent)
    setState({ sessionStatus: status, sessions: withOpenRoot(sortSessions(rows.flatMap((page) => page.rows)), status),
      ...(view === undefined ? {} : { view }),
      carouselSessions: sortSessions(container.state.carouselSessions?.map((row) => ({ ...row, ...rowStatus(status, row.id) })) ?? []) })
  }

  const readSessionStatus = async (owner: RemoteTransport) => {
    if (statusReadOwner === owner) return
    statusReadOwner = owner
    statusReadPending = true
    const revision = statusFrameRevision
    let outcome: RemoteRequestOutcome | undefined
    try {
      outcome = await owner.request("session.status")
    } catch {
      console.error("Session status read failed")
    } finally {
      if (statusReadOwner === owner) statusReadPending = false
    }
    if (!isCurrentConnection(owner)) return
    if (revision !== statusFrameRevision || (statusBaseline && container.state.sessionStatus !== undefined)) {
      if (statusReloadLocal || carouselRefreshPending) void reloadStatusFirstPage(owner)
      return
    }
    const status = outcome?.status === "ok" ? parseSessionStatus(outcome.value) : undefined
    if (status !== undefined) {
      statusReadAttempts = 0
      statusBaseline = true
      publishSessionStatus(status)
    } else {
      statusReadOwner = undefined
      if (statusReadAttempts < maxStatusReadRetries) {
        const delay = 500 * 2 ** statusReadAttempts
        statusReadAttempts += 1
        schedule(() => {
          if (isCurrentConnection(owner) && !statusBaseline) void readSessionStatus(owner)
        }, delay)
      }
    }
    carouselRevision += 1
    carouselRefreshPending = true
    void reloadStatusFirstPage(owner)
  }

  const applyStatusFrame = (owner: RemoteTransport, frame: { readonly running: readonly string[]; readonly attention: readonly string[]; readonly outstanding?: readonly string[]; readonly failed?: readonly string[]; readonly lost?: readonly string[] }) => {
    if (!isCurrentConnection(owner)) return
    signalRecovery()
    statusFrameRevision += 1
    const status = { running: new Set(frame.running), attention: new Set(frame.attention), outstanding: new Set(frame.outstanding ?? []), failed: new Set(frame.failed ?? []), lost: new Set(frame.lost ?? []) }
    const previous = container.state.sessionStatus
    const runningChanged = previous === undefined || previous.running.size !== status.running.size ||
      [...status.running].some((id) => !previous.running.has(id))
    const changed = previous === undefined || previous.running.size !== status.running.size || previous.attention.size !== status.attention.size ||
      previous.outstanding.size !== status.outstanding.size || [...status.outstanding].some((id) => !previous.outstanding.has(id)) ||
      previous.failed.size !== status.failed.size || [...status.failed].some((id) => !previous.failed.has(id)) ||
      previous.lost.size !== status.lost.size || [...status.lost].some((id) => !previous.lost.has(id)) ||
      [...status.running].some((id) => !previous.running.has(id)) || [...status.attention].some((id) => !previous.attention.has(id))
    statusBaseline = true
    publishSessionStatus(status, true)
    if (changed || container.state.carouselStatus === "error") {
      carouselRevision += 1
      carouselRefreshPending = true
    }
    if (runningChanged) invalidateUsage()
    const team = container.state.team
    if (teamWatching && team !== undefined) {
      const running = status.running.has(team.rootID)
      const transition = previous?.running.has(team.rootID) !== running
      if (transition && team.shellStatus !== "unsupported") void loadTeamShells(owner, selectionToken, team.rootID)
      if (activityWatching && (transition || running)) void loadFamilyActivity(owner, team.rootID)
    }
    if (changed) statusReloadLocal = true
    if (statusReloadLocal || carouselRefreshPending) void reloadStatusFirstPage(owner)
    resumeLive(owner, "status")
  }

  const reloadStatusFirstPage = async (owner: RemoteTransport) => {
    if (!isCurrentConnection(owner) || (!statusReloadLocal && !carouselRefreshPending)) return
    if (container.state.selectedWorkspaceID === undefined && !carouselRefreshPending) return
    if (statusReloading) return
    const now = monotonicNow()
    const localReady = statusReloadLocal && container.state.selectedWorkspaceID !== undefined && loadingPage?.token !== sessionsToken && inventoryRead?.owner !== owner
    const loadLocal = localReady && now - lastStatusReload >= inventoryCooldownMs
    const waitingForStatus = statusReadOwner === owner && statusReadPending && !statusBaseline
    if (waitingForStatus && !statusReloadLocal) return
    const loadCarousel = carouselRefreshPending && !waitingForStatus && now - lastCarouselReload >= inventoryCooldownMs
    if (!loadLocal && !loadCarousel) {
      const localDelay = localReady ? Math.max(1, Math.ceil(inventoryCooldownMs - (now - lastStatusReload))) : Infinity
      const carouselDelay = carouselRefreshPending && !waitingForStatus ? Math.max(1, Math.ceil(inventoryCooldownMs - (now - lastCarouselReload))) : Infinity
      const delay = Math.min(localDelay, carouselDelay)
      cancelStatusReload?.()
      if (!Number.isFinite(delay)) return
      cancelStatusReload = schedule(() => {
        cancelStatusReload = undefined
        if (isCurrentConnection(owner)) void reloadStatusFirstPage(owner)
      }, delay)
      return
    }
    statusReloading = true
    if (loadLocal) { statusReloadLocal = false; lastStatusReload = now }
    if (loadCarousel) { carouselRefreshPending = false; lastCarouselReload = now }
    try {
      await Promise.all([
        ...(loadLocal ? [loadSessions(sessionsToken)] : []),
        ...(loadCarousel ? [loadCarouselSessions(owner, carouselRevision)] : []),
      ])
    } finally {
      statusReloading = false
      if (statusReloadLocal || carouselRefreshPending) void reloadStatusFirstPage(owner)
    }
  }

  let carouselNotice: string | undefined
  let carouselRetries = 0
  let cancelCarouselRetry: (() => void) | undefined
  const retryCarouselSessions = (owner: RemoteTransport) => {
    cancelCarouselRetry?.()
    cancelCarouselRetry = schedule(() => {
      cancelCarouselRetry = undefined
      if (!isCurrentConnection(owner) || container.state.carouselStatus !== "error") return
      carouselRevision += 1
      carouselRefreshPending = true
      void reloadStatusFirstPage(owner)
    }, Math.min(inventoryCooldownMs * 2 ** carouselRetries, offlineProbeCapMs))
    carouselRetries += 1
  }
  const loadCarouselSessions = async (owner: RemoteTransport, revision: number) => {
    if (container.state.carouselSessions?.length === 0 && container.state.carouselStatus !== "loading" && container.state.carouselStatus !== "ready") setState({ carouselStatus: "loading" })
    const rows = (value: unknown, group: "waiting" | "running" | "idle") => {
      const response = typeof value === "object" && value !== null ? Reflect.get(value, "data") : undefined
      const status = container.state.sessionStatus ?? (typeof response === "object" && response !== null ? parseSessionStatus(Reflect.get(response, "status")) : undefined)
      return readSessionInfoList(response).flatMap((entry) => {
        const session = readSessionInfo(entry)
        return session !== undefined && !hiddenSession(session.id) && !session.archived && !session.removed && !archiveIntents.get(session.id)?.archived ? [{ ...session, running: group === "running", attention: group === "waiting",
          ...(status === undefined ? {} : rowStatus(status, session.id, container.state.sessionStatus !== undefined)) }] : []
      })
    }
    const withWorkspaceNames = (sessions: readonly (SessionInfoView & { readonly running: boolean })[]) => sessions.filter(row => !hiddenSession(row.id) && !archiveIntents.get(row.id)?.archived).map((row) => ({ ...row,
      workspaceName: container.state.sessionGroups.find((group) => group.projectID === row.projectID && group.directory === row.directory && group.workspaceID === row.workspaceID)?.name
        ?? row.directory?.split("/").filter(Boolean).at(-1) ?? row.projectID ?? "Workspace" }))
    const list = (status: "waiting" | "running" | "idle") => owner.request("session.list", {
      input: { limit: carouselLimit, order: "active", status, parentID: null, background: "exclude" },
    })
    const waiting = container.state.sessionStatus !== undefined && !hasWaitingSession(container.state.sessionStatus) ? undefined : await list("waiting")
    if (!isCurrentConnection(owner) || revision !== carouselRevision) return
    const waitingUnavailable = waiting !== undefined && waiting.status !== "ok"
    if (waitingUnavailable) {
      if (isAgentUnavailable(waiting)) {
        setState({ ...markAgentOffline(), carouselStatus: "error" })
        return
      }
      carouselNotice = describeOutcome(waiting, "Waiting Sessions")
      setState({ notice: carouselNotice })
    }
    const waitingRows = waiting?.status === "ok" ? rows(waiting.value, "waiting") : []
    const current = waitingRows.length >= carouselLimit ? undefined : await list("running")
    if (!isCurrentConnection(owner) || revision !== carouselRevision) return
    if (current !== undefined && current.status !== "ok") {
      if (isAgentUnavailable(current)) {
        setState({ ...markAgentOffline(), carouselStatus: "error" })
        return
      }
      carouselNotice = describeOutcome(current, "Running Sessions")
      setState({ notice: carouselNotice, carouselStatus: "error" })
      retryCarouselSessions(owner)
      return
    }
    const running = sortSessions([...waitingRows, ...(current === undefined ? [] : rows(current.value, "running"))]).slice(0, carouselLimit)
    const recent = running.length === carouselLimit ? undefined : await list("idle")
    if (!isCurrentConnection(owner) || revision !== carouselRevision) return
    if (recent !== undefined && recent.status !== "ok") {
      syncSessionTitles(running)
      if (isAgentUnavailable(recent)) {
        setState({ ...markAgentOffline(), carouselSessions: withWorkspaceNames(running), carouselStatus: "error", notifications: delivery.entries() })
        return
      }
      carouselNotice = describeOutcome(recent, "Recent Sessions")
      setState({ notice: carouselNotice, carouselSessions: withWorkspaceNames(running), carouselStatus: "error", notifications: delivery.entries() })
      retryCarouselSessions(owner)
      return
    }
    const combined = sortSessions([...running, ...(recent === undefined ? [] : rows(recent.value, "idle"))]).slice(0, carouselLimit)
    syncSessionTitles(combined)
    const recovered = !waitingUnavailable && carouselNotice !== undefined && container.state.notice === carouselNotice
    if (!waitingUnavailable) carouselNotice = undefined
    setState({ carouselSessions: withWorkspaceNames(combined), carouselStatus: waitingUnavailable ? "error" : "ready", notifications: delivery.entries(),
      ...(recovered ? { notice: undefined } : {}) })
    if (waitingUnavailable) retryCarouselSessions(owner)
    else carouselRetries = 0
  }

  const loadSessions = async (token: number, cursor?: string, direction: "next" | "previous" = "next", rebase = cursor === undefined && sessionPages.length > 0 && !container.state.sessionRowsStale) => {
    const active = transport
    const workspace = container.state.selectedWorkspaceID
    if (!active || workspace === undefined || token !== sessionsToken || loadingPage?.token === token) return
    loadingPage?.controller.abort()
    const archiveEpoch = sessionArchiveEpoch
    const pageRead = { token, controller: new AbortController(), invalidated: false }
    loadingPage = pageRead
    activeListArchiveEpochs.set(pageRead, archiveEpoch)
    if (cursor === undefined) statusReloadLocal = false
    setState({ sessionPageLoading: cursor !== undefined || rebase, sessionPaginationLoading: cursor !== undefined })
    try {
    const current = () => token === sessionsToken && isCurrentConnection(active) && workspace === container.state.selectedWorkspaceID
    const query = {
      workspace,
      limit: sessionPageSize,
      order: "active",
      parentID: null,
      background: "exclude",
      searchFields: "summary",
      ...(container.state.sessionQuery.trim() === "" ? {} : { search: container.state.sessionQuery.trim() }),
      ...(container.state.sessionFilter === "all" ? {} : { status: container.state.sessionFilter }),
    }
    const anchorIndex = rebase ? sessionPages.flatMap((page) => page.rows).findIndex((row) => row.id === sessionListAnchor) : -1
    let failed = false
    const read = async (input: Readonly<Record<string, unknown>>) => {
      const listed = await active.request("session.list", { input, signal: pageRead.controller.signal })
      if (!current()) return undefined
      if (listed.status !== "ok") {
        failed = true
        if (anchorIndex >= 0) {
          setState({ sessionListNotice: sessionListRefreshNotice(listed) })
          return undefined
        }
        setState(listFailure(listed, "Session list"))
        return undefined
      }
      const response = typeof listed.value === "object" && listed.value !== null ? Reflect.get(listed.value, "data") : undefined
      if (typeof response === "object" && response !== null && Reflect.get(response, "stale") === true) return "stale" as const
      const pageStatus = typeof response === "object" && response !== null ? parseSessionStatus(Reflect.get(response, "status")) : undefined
      const rows = readSessionInfoList(response).flatMap((entry) => {
        const id = typeof entry === "object" && entry !== null ? (entry as { id?: unknown }).id : undefined
        const info = readSessionInfo(entry,
          typeof id !== "string" ? {} : container.state.sessionStatus !== undefined ? rowStatus(container.state.sessionStatus, id)
            : pageStatus === undefined ? {} : rowStatus(pageStatus, id, false))
        return info ? [info] : []
      })
      const cursors = typeof response === "object" && response !== null ? Reflect.get(response, "cursor") : undefined
      const next = typeof cursors === "object" && cursors !== null ? Reflect.get(cursors, "next") : undefined
      const previous = typeof cursors === "object" && cursors !== null ? Reflect.get(cursors, "previous") : undefined
      if (typeof input.cursor === "string" && (input.cursor === next || input.cursor === previous)) {
        failed = true
        if (anchorIndex >= 0) {
          setState({ sessionListNotice: "The device repeated a Session list cursor while refreshing. Existing Sessions remain available." })
          return undefined
        }
        setState({ sessionListStatus: "error", connection: { kind: "error", message: "The device repeated a Session list cursor." } })
        return undefined
      }
      return { rows, ...(typeof next === "string" && next.length > 0 ? { next } : {}), ...(typeof previous === "string" && previous.length > 0 ? { previous } : {}) }
    }
    const first = await read({ ...query, ...(cursor === undefined ? {} : { cursor }),
      ...(anchorIndex < 0 ? {} : { around: sessionListAnchor, before: anchorIndex % sessionPageSize }) })
    if (loadingPage !== pageRead) return
    if (first === "stale") {
      loadingPage = undefined
      setState({ sessionPageLoading: false, sessionPaginationLoading: false })
      if (!rebase) await loadSessions(token, undefined, "next", true)
      return
    }
    const pages = first === undefined ? [] : [first]
    const target = rebase ? sessionPages.length : 1
    let stale = false
    const extend = async (side: "next" | "previous") => {
      const cursor = side === "next" ? pages.at(-1)?.next : pages[0]?.previous
      if (cursor === undefined) return false
      const page = await read({ ...query, cursor })
      if (page === "stale") { stale = true; return false }
      if (page === undefined) return false
      if (side === "next") pages.push(page)
      if (side === "previous") pages.unshift(page)
      return true
    }
    if (first !== undefined && rebase) {
      for (let index = 0; index < Math.floor(Math.max(0, anchorIndex) / sessionPageSize); index += 1) if (!await extend("previous")) break
      while (pages.length < target) if (stale || failed || !await extend("next")) break
      while (pages.length < target) if (stale || failed || !await extend("previous")) break
    }
    if (loadingPage === pageRead) loadingPage = undefined
    if (!current()) return
    setState({ sessionPageLoading: false, sessionPaginationLoading: false })
    if (first === undefined || stale || failed) {
      if (stale) statusReloadLocal = true
      if (statusReloadLocal) void reloadStatusFirstPage(active)
      return
    }
    const overlayArchive = <T extends SessionInfoView>(row: T): T => {
      const pending = archiveIntents.get(row.id)
      if (pending?.archived) return applySessionArchiveRow(row, true, pending.removed)
      const edit = sessionArchiveEdits.get(row.id)
      return edit !== undefined && edit.epoch > archiveEpoch
        ? applySessionArchiveRow(row, edit.archived, edit.removed, edit.removedAt)
        : row
    }
    const settled = pages.map((page) => ({ ...page, rows: page.rows.filter(row => !hiddenSession(row.id) && (!row.parentID || !hiddenSession(row.parentID))).map((row) => overlayArchive({ ...row,
      ...(container.state.sessionStatus === undefined ? {} : rowStatus(container.state.sessionStatus, row.id)) })) }))
    sessionPages = cursor === undefined ? settled : direction === "next"
      ? [...sessionPages, ...settled].slice(-retainedSessionPages)
      : [...settled, ...sessionPages].slice(0, retainedSessionPages)
    const settledRows = sessionPages.flatMap((item) => item.rows)
    if (openRootInfo !== undefined) {
      const matchedRoot = settledRows.find((row) => row.id === openRootInfo!.id)
      if (matchedRoot !== undefined) {
        openRootInfo = matchedRoot
        if (openRootReconcile?.sessionID === matchedRoot.id) cancelOpenRootReconcile()
      }
    }
    const sessions = withOpenRoot(sortSessions(settledRows)).map((item) => {
      const previous = container.state.sessions.find((row) => row.id === item.id)
      return replaceEqualDeep(previous, item)
    })
    syncSessionTitles(sessions)
    setState({
      ...recoveredConnection(active),
      sessions,
      advertised: sessions.map((session) => session.id),
      selectedSessionInfo: sessions.find((session) => session.id === container.state.activeSessionID) ?? container.state.selectedSessionInfo,
      sessionListStatus: "ready",
      sessionListNotice: archiveNotice(),
      sessionRowsStale: false,
      sessionPageLoading: false,
      sessionPaginationLoading: false,
      sessionHasPrevious: sessionPages[0]?.previous !== undefined,
      sessionHasNext: sessionPages.at(-1)?.next !== undefined,
      notifications: delivery.entries(),
    })
    if (cursor === undefined && container.state.sessionFilter === "all" && container.state.sessionQuery.trim() === "" && openRootInfo !== undefined && !openRootInfo.archived) {
      const activeWorkspace = container.state.sessionGroups.find((group) => group.id === container.state.selectedWorkspaceID)
      if (activeWorkspace && isConversationRoot(openRootInfo) && openRootInfo.origin !== "dots-unattributed" &&
        openRootInfo.projectID === activeWorkspace.projectID && openRootInfo.directory === activeWorkspace.directory &&
        openRootInfo.workspaceID === activeWorkspace.workspaceID && !settledRows.some((row) => row.id === openRootInfo!.id)) {
        void reconcileMissingOpenRoot(active, openRootInfo.id)
      }
    }
    if (cursor === undefined) void readSessionStatus(active)
    if (statusReloadLocal) void reloadStatusFirstPage(active)
    resumeSends()
    } finally {
      activeListArchiveEpochs.delete(pageRead)
      pruneSessionArchiveEdits()
    }
  }

  const loadSessionGroups = async (token: number) => {
    const owner = transport
    if (owner === undefined) return
    const outcome = await owner.request("workspace.list", { input: { sessionsOnly: true } })
    if (token !== sessionsToken || !isCurrentConnection(owner)) return
    if (outcome.status !== "ok") {
      setState(listFailure(outcome, "Session workspaces"))
      return
    }
    const groups = readWorkspaces(outcome.value)
    if (groups === undefined) {
      setState({ sessionListStatus: "error", connection: { kind: "error", message: "The device returned unreadable Session workspaces." } })
      return
    }
    const selectedWorkspaceID = groups.some((group) => group.id === container.state.selectedWorkspaceID)
      ? container.state.selectedWorkspaceID : selectedConnectorWorkspace({ sessionGroups: groups, selectedSessionInfo: openRootInfo }) ?? groups[0]?.id
    const sameWorkspace = selectedWorkspaceID === container.state.selectedWorkspaceID
    const pageToken = sameWorkspace && loadingPage?.token !== token ? token : ++sessionsToken
    if (!sameWorkspace) sessionPages = []
    setState({ ...recoveredConnection(owner), sessionGroups: groups, selectedWorkspaceID,
      carouselSessions: container.state.carouselSessions?.map((row) => ({ ...row, workspaceName: groups.find((group) =>
        group.projectID === row.projectID && group.directory === row.directory && group.workspaceID === row.workspaceID)?.name ?? row.workspaceName })),
      ...(sameWorkspace ? {} : { sessions: [], advertised: [], sessionListNotice: undefined, sessionRowsStale: false, sessionPageLoading: false, sessionPaginationLoading: false, sessionHasNext: false, sessionHasPrevious: false }),
      sessionListStatus: selectedWorkspaceID === undefined ? "ready" : sameWorkspace && container.state.sessionListStatus === "ready" ? "ready" : "loading" })
    if (selectedWorkspaceID !== undefined) await loadSessions(pageToken)
  }

  let scheduledCoordination: RemoteTransport | undefined
  const invalidateCoordination = (owner: RemoteTransport) => {
    const scope = currentScope()
    if (!isCurrentConnection(owner) || scope === undefined) return
    const queryKey = remoteKeys.coordination(scope)
    if (scheduledCoordination === owner && queryClient.getQueryState(queryKey)?.isInvalidated) return
    void queryClient.invalidateQueries({ queryKey, exact: true }, { cancelRefetch: false })
    if (scheduledCoordination === owner) return
    scheduledCoordination = owner
    queueMicrotask(() => {
      if (scheduledCoordination !== owner) return
      scheduledCoordination = undefined
      if (!isCurrentConnection(owner) || !inScope(scope)) return
      const continuity = { queryKey: remoteKeys.projectContinuities(scope) }
      void queryClient.cancelQueries(continuity).then(() => {
        if (!isCurrentConnection(owner) || !inScope(scope)) return
        void queryClient.invalidateQueries(continuity, { cancelRefetch: false })
      })
    })
  }

  let lastInventoryRefresh = -Infinity
  const refreshInventoryDependents = (owner: RemoteTransport) => {
    lastInventoryRefresh = monotonicNow()
    setState({ inventoryRevision: (container.state.inventoryRevision ?? 0) + 1 })
    invalidateSessionInventoryQueries()
    invalidateCoordination(owner)
    invalidateUsage()
    resumeCatalogRetries()
    const team = container.state.team
    if (teamWatching && team) {
      if (activityWatching && team.status !== "unsupported" && selectionReadyToken === selectionToken)
        void loadTeam(owner, selectionToken, team.rootID, undefined, "office")
      void loadTeamShells(owner, selectionToken, team.rootID)
    }
    const sessionID = container.state.activeSessionID
    if (sessionID !== undefined && selectionReadyToken === selectionToken && subscribedSessionID === sessionID) {
      void confirmWatermark(owner, sessionID, selectionToken)
      void loadReview(owner, sessionID, selectionToken)
    }
  }

  const applySessionsFrame = (owner: RemoteTransport, phase: "leading" | "trailing" | "sustained" | "manual" = "leading") => {
    if (!isCurrentConnection(owner)) return
    if (phase === "leading" || phase === "manual") {
      if (loadingPage) loadingPage.invalidated = true
      signalRecovery()
    }
    if (cancelSessionsFrameWindow && phase !== "manual") {
      sessionsFrameQueued = true
      return
    }
    cancelSessionsFrameWindow?.()
    sessionsFrameQueued = false
    const refresh = phase !== "sustained" || monotonicNow() - lastInventoryRefresh >= inventoryCooldownMs
    cancelSessionsFrameWindow = schedule(() => {
      cancelSessionsFrameWindow = undefined
      if (!isCurrentConnection(owner) || owner.status().kind !== "open") return
      if (sessionsFrameQueued) applySessionsFrame(owner, phase === "leading" || phase === "manual" ? "trailing" : "sustained")
      else if (!refresh) refreshInventoryDependents(owner)
    }, sessionsFrameWindowMs)
    if (refresh) refreshInventoryDependents(owner)
    if (container.state.sessionListStatus === "ready" || (container.state.carouselSessions?.length ?? 0) > 0) {
      carouselRefreshPending = true
    }
    cancelSearch?.()
    cancelSearch = undefined
    if (loadingPage?.token === sessionsToken && loadingPage.invalidated && !inventoryRead?.revalidating) {
      sessionsToken += 1
      loadingPage.controller.abort()
      loadingPage = undefined
      setState({ sessionPageLoading: false, sessionPaginationLoading: false })
    }
    void refreshSessionGroups(owner)
  }

  const refreshSessionGroups = async (owner: RemoteTransport) => {
    if (inventoryRead?.owner === owner) {
      inventoryRead.queued = true
      return
    }
    const read = { owner, queued: false, revalidating: false }
    inventoryRead = read
    await Promise.resolve()
    while (isCurrentConnection(owner)) {
      read.queued = false
      await loadSessionGroups(sessionsToken)
      if (!read.queued) break
      read.revalidating = true
    }
    if (inventoryRead !== read) return
    inventoryRead = undefined
    if (statusReloadLocal || carouselRefreshPending) void reloadStatusFirstPage(owner)
  }

  const selectSession = async (sessionID: string, verified?: SessionInfoView) => {
    if (hiddenSession(sessionID) || archiveIntents.get(sessionID)?.removed) return
    if (sessionID !== container.state.activeSessionID) discardBatch()
    cancelSnapshotWork()
    clearSubscriptionResubscribe()
    resetSubscriptionLossRetries(transport)
    resetCapturedRefresh()
    stopFormRead()
    if (container.state.activeSessionID !== sessionID) clearImageSources()
    oversizedReads.forEach((controller) => controller.abort())
    oversizedReads.clear()
    if (activeUpload) cancelUpload("Attachment upload was cancelled by Session selection. Files were not sent.")
    const active = transport
    const socket = active && ownedSubscriptions.get(active)
    // One selection owns the view; a superseded selection never writes state again.
    const token = ++selectionToken
    stopTeamReads(true)
    resetSessionUsage()
    selectionReads.abort()
    selectionReads = new AbortController()
    const reconciliation = { token }
    reconcilingSession = reconciliation
    syncInteraction()
    const resetSessionList = container.state.sessionQuery.trim() !== "" || container.state.sessionFilter !== "all"
    if (resetSessionList) {
      cancelSearch?.()
      cancelSearch = undefined
      if (container.state.selectedWorkspaceID !== undefined) sessionsToken += 1
      sessionPages = []
      setState({ sessionQuery: "", sessionFilter: "all", sessions: [], advertised: [], sessionListStatus: "loading", sessionListNotice: undefined, sessionRowsStale: false, sessionHasNext: false, sessionHasPrevious: false })
    }
    selectionReadyToken = undefined
    selectionFailedToken = undefined
    const previousRootID = container.state.team?.rootID
    const known = verified ?? container.state.sessions.find((session) => session.id === sessionID) ?? container.state.carouselSessions?.find((session) => session.id === sessionID) ??
      (container.state.selectedSessionInfo?.id === sessionID ? container.state.selectedSessionInfo : undefined)
    const rootHint = container.state.team?.tasks.find((task) => task.sessionID === sessionID)?.parentID ?? (sessionID === previousRootID ? previousRootID : undefined)
    const info = known ?? { id: sessionID, title: sessionID, updatedAt: 0, archived: false, ...(rootHint === undefined ? {} : { parentID: rootHint }) }
    const rootID = info.parentID ?? sessionID
    if (openRootInfo?.id !== rootID) {
      cancelOpenRootReconcile()
      openRootInfo = (rootID === sessionID ? known : container.state.sessions.find((item) => item.id === rootID) ?? container.state.carouselSessions?.find((item) => item.id === rootID))
    }
    const sameFamily = previousRootID === rootID && container.state.team !== undefined
    const retainedTeam = teamWatching ? sameFamily && container.state.team
      ? { ...container.state.team, pageLoading: false, refreshing: false, sideChatLoading: false }
      : emptyTeam(rootID, "loading") : undefined
    // Reopening the Session already shown keeps its verified transcript until the new snapshot replaces it.
    const reopening = container.state.view?.id === sessionID && container.state.live?.sessionID === sessionID && container.state.live.verified
    if (!reopening) {
      pagedHistory = false
      olderPages.clear()
      followingPages.clear()
      historyRows.clear()
      historyChanges.clear()
      unloaded.clear()
      reader = undefined
    }
    setState({ activeSessionID: sessionID, closedSessionID: undefined, selectedSessionInfo: info,
      sessionUsage: container.state.sessionUsage?.sessionID === sessionID ? container.state.sessionUsage : undefined,
      view: reopening && container.state.view
        ? { ...container.state.view, requestsStatus: undefined, requestReadiness: undefined, autonomy: container.state.view.autonomy && { ...container.state.view.autonomy, effectivePending: true } }
        : withUnsyncedSendMessages(sessionID, createSessionView(sessionID)), team: retainedTeam,
      familyActivity: activityWatching ? sameFamily ? container.state.familyActivity : { rootID, status: "loading", members: [] } : undefined,
      teamCues: sameFamily ? container.state.teamCues : [], todos: reopening ? container.state.todos : undefined,
      history: reopening ? container.state.history : undefined, notice: undefined, live: { sessionID, status: "loading", verified: reopening } })
    if (!active || !socket) {
      selectionFailedToken = token
      if (teamWatching) setState({ team: emptyTeam(rootID, "error") })
      return
    }
    const ownsSocket = () => isCurrentConnection(active) && ownedSubscriptions.get(active) === socket && active.status().kind === "open"
    const ownsSelection = () => ownsSocket() && token === selectionToken && container.state.activeSessionID === sessionID
    if (known === undefined) {
      const lookedUp = await active.request("session.get", { sessionID, signal: selectionReads.signal, timeoutMs: 5_000 })
      if (!ownsSelection()) return
      const value = lookedUp.status === "ok" && typeof lookedUp.value === "object" && lookedUp.value !== null ? Reflect.get(lookedUp.value, "data") : undefined
      const resolved = readSessionInfo(value)
      if (resolved?.id === sessionID) {
        setState({ selectedSessionInfo: resolved })
        syncSessionTitle(sessionID, resolved.title)
        if (resolved.parentID === undefined) openRootInfo = resolved
      }
    }
    const selectedInfo = container.state.selectedSessionInfo
    const selectedRootID = selectedInfo?.parentID ?? sessionID
    if (selectedRootID !== sessionID && openRootInfo?.id !== selectedRootID) {
      const parent = await active.request("session.get", { sessionID: selectedRootID, signal: selectionReads.signal, timeoutMs: 5_000 })
      if (!ownsSelection()) return
      const value = parent.status === "ok" && typeof parent.value === "object" && parent.value !== null ? Reflect.get(parent.value, "data") : undefined
      const resolved = readSessionInfo(value)
      if (resolved?.id === selectedRootID && resolved.parentID === undefined) openRootInfo = resolved
    }
    const rootInfo = openRootInfo?.id === selectedRootID ? openRootInfo : selectedInfo
    const group = container.state.sessionGroups.find((candidate) => candidate.projectID === rootInfo?.projectID && candidate.directory === rootInfo.directory && candidate.workspaceID === rootInfo.workspaceID)
    const workspaceChanged = group !== undefined && group.id !== container.state.selectedWorkspaceID
    const refreshList = resetSessionList || container.state.sessionListStatus === "loading" && sessionPages.length === 0 && loadingPage?.token !== sessionsToken
    if (workspaceChanged || refreshList && container.state.selectedWorkspaceID !== undefined) {
      if (workspaceChanged && !resetSessionList) sessionsToken += 1
      sessionPages = []
      setState({ ...(workspaceChanged ? { selectedWorkspaceID: group.id } : {}), sessions: [], advertised: [], sessionListStatus: "loading", sessionListNotice: undefined, sessionHasNext: false, sessionHasPrevious: false })
      void loadSessions(sessionsToken)
    }
    // The subscription is sent first and the snapshot and Session reads follow without waiting for it.
    // Their results apply only once the subscription is confirmed, events that arrive after it are
    // queued and reconciled against the snapshot watermark, and a watermark check after the snapshot
    // applies covers events between the snapshot read and the subscription taking effect.
    if (!ownsSelection()) return
    if (subscribedSessionID === sessionID) releaseSubscription(active, sessionID)
    let stream: LiveStream | undefined
    const owned = beginHydration(sessionID, () => stream === undefined ? ownsSelection() : ownsStream(stream))
    const subscribing = active.request("event.subscribe", { sessionID })
    const snapshotRead = readHead(active, owned, owned.validator)
    const confirmed = subscribing.then((outcome) => outcome.status === "ok")
    const snapshotStage = Promise.withResolvers<boolean>()
    const sessionReads = loadSessionReads(sessionID, token, undefined, confirmed)
    const pendingInputs = loadPendingInputs(active, sessionID, token, snapshotStage.promise)
    const subscribed = await subscribing
    const id = subscriptionID(subscribed)
    if (!ownsSelection() || hydration !== owned) {
      snapshotStage.resolve(false)
      if (id && ownsSocket()) void active.request("event.unsubscribe", { sessionID, input: { subscription_id: id } })
      endHydration(owned)
      return
    }
    if (!id) {
      snapshotStage.resolve(false)
      owned.controller.abort()
      endHydration(owned)
      // The selection left the previous session behind, so its stream ends even when
      // this one is not available.
      if (subscribedSessionID !== undefined && subscribedSessionID !== sessionID) {
        releaseSubscription(active, subscribedSessionID)
      }
      // A recovery on a replacement connection can already own this Session's stream.
      if (token !== selectionToken || container.state.activeSessionID !== sessionID || subscribed.status === "ok" || ownedSubscriptions.get(active)?.has(sessionID)) return
      selectionFailedToken = token
      const refused = refusedLive(sessionID, refusalCause("subscribe", subscribed))
      setState({ live: refused, ...refusalNotice(refused),
        ...(teamWatching ? { team: sameFamily && container.state.team?.rootID === rootID
          ? { ...container.state.team, status: "error", pageLoading: false, refreshing: false }
          : emptyTeam(rootID, "error") } : {}) })
      return
    }
    registerSubscription(active, sessionID, id)
    stream = liveStream(active, sessionID, token)
    const previous = subscribedSessionID
    subscribedSessionID = sessionID
    interactionToken = token
    syncInteraction()
    if (previous !== undefined && previous !== sessionID) releaseSubscription(active, previous)
    setState({ live: liveOf(sessionID, "live") })
    const resumeTeam = (root: string, retained: boolean) => {
      if (!teamWatching) return
      const team = container.state.team
      if (!retained || team?.status !== "ready") void loadTeam(active, token, root)
      if (retained && team?.status === "ready" && interruptedTeamRefresh === root) void loadTeam(active, token, root, undefined, "all")
      void loadTeamShells(active, token, root, false)
      if (retained && activityWatching) void loadFamilyActivity(active, root)
    }
    const continueWithoutHistory = async (notice?: string, cause?: LiveCause) => {
      selectionReadyToken = token
      endHydration(owned)
      setState({ ...(notice === undefined ? { history: { status: "stale" } as const } : { notice }),
        ...(cause === undefined ? {} : { live: liveOf(sessionID, "live", cause) }),
        ...(teamWatching && !sameFamily ? { team: emptyTeam(rootID, "loading") } : {}) })
      resumeTeam(rootID, sameFamily)
      void loadCapturedChanges(active, sessionID, token)
      void loadReview(active, sessionID, token)
      snapshotStage.resolve(true)
      await Promise.all([sessionReads, pendingInputs])
      if (!owned.owns()) return
      if (reconcilingSession === reconciliation) reconcilingSession = undefined
      resumeSends()
    }
    try {
      const { outcome, validator } = await settleHead(active, owned, snapshotRead)
      if (hydration !== owned || !owned.owns()) return
      if (sessionGone(outcome, sessionID)) {
        selectionReadyToken = token
        endHydration(owned)
        snapshotStage.resolve(true)
        if (reconcilingSession === reconciliation) reconcilingSession = undefined
        retireRemovedSession(sessionID)
        return
      }
      if (outcome.status !== "ok") {
        return await continueWithoutHistory(historyFailure(outcome), refusalCause("snapshot", outcome))
      }
      const applied = applySnapshot(owned, outcome.value, validator)
      if (applied === "invalid") {
        return await continueWithoutHistory("The session snapshot was not readable, so the current history is kept.", unreadableSnapshot)
      }
      if (applied === "stale") {
        await continueWithoutHistory()
        return
      }
      const view = applied.view
      resetSubscriptionLossRetries(active, sessionID)
      selectionReadyToken = token
      const teamRootID = applied.parentID ?? container.state.selectedSessionInfo?.parentID ?? sessionID
      const retained = sameFamily && teamRootID === container.state.team?.rootID
      publishHead(owned, { view, live: { sessionID, status: "live", verified: true },
        history: applied.history, team: teamWatching ? retained ? container.state.team : emptyTeam(teamRootID, "loading") : undefined,
        familyActivity: activityWatching ? retained ? container.state.familyActivity : { rootID: teamRootID, status: "loading", members: [] } : undefined,
        teamCues: retained ? container.state.teamCues : [],
        selectedSessionInfo: applied.selectedSessionInfo ?? (container.state.selectedSessionInfo?.id === sessionID
          ? { ...container.state.selectedSessionInfo, title: view.title ?? container.state.selectedSessionInfo.title, agent: view.agent ?? container.state.selectedSessionInfo.agent,
              model: view.autoModel ? undefined : view.model ?? container.state.selectedSessionInfo.model, modelLabel: view.autoModel ? undefined : modelLabel(view.model) ?? container.state.selectedSessionInfo.modelLabel,
              ...(view.archived === undefined ? {} : { archived: view.archived }),
              ...(view.removed === undefined ? {} : { removed: view.removed }),
              ...(applied.parentID === undefined ? {} : { parentID: applied.parentID }) }
          : container.state.selectedSessionInfo) }, applied.validator)
      if (applied.selectedSessionInfo?.id === sessionID && openRootInfo?.id === sessionID &&
        (applied.selectedSessionInfo.archived !== openRootInfo.archived || applied.selectedSessionInfo.removed !== openRootInfo.removed)) {
        applySessionArchiveState(sessionID, applied.selectedSessionInfo.archived, applied.selectedSessionInfo.removed, applied.selectedSessionInfo.removedAt)
      }
      if (view.title !== undefined) syncSessionTitle(sessionID, view.title)
      resumeTeam(teamRootID, retained)
      settleConfirmedSends(sessionID, view.messages)
      const stream = applied.heldReader ? liveStream(active, sessionID, token) : undefined
      if (stream !== undefined) void refreshReader(stream)
      if (reopening) refreshParts(view.messages)
      void loadScenarios()
      void loadCapturedChanges(active, sessionID, token)
      void loadReview(active, sessionID, token)
      void confirmWatermark(active, sessionID, token, true)
    } finally {
      snapshotStage.resolve(owned.owns())
      endHydration(owned)
    }
    await Promise.all([sessionReads, pendingInputs])
    if (!owned.owns()) return
    if (reconcilingSession === reconciliation) reconcilingSession = undefined
    resumeSends()
  }

  /** Resyncs when the Session logged events past the watermark applied at reply time, as when an event landed between a snapshot read and the subscription taking effect or while the connector or its event stream was away. Events still in transit are already applied by then and do not count. */
  const confirmWatermark = async (owner: RemoteTransport, sessionID: string, token: number, opening = false) => {
    const stream = liveStream(owner, sessionID, token)
    if (stream === undefined || !ownsStream(stream)) return
    if (watermarkRead && sameStream(watermarkRead.stream, stream)) {
      watermarkRead.trailing = true
      return
    }
    const read = { stream, controller: new AbortController(), trailing: false }
    const ownsRead = () => watermarkRead === read && ownsStream(stream)
    watermarkRead?.controller.abort()
    watermarkRead = read
    try {
      do {
        read.trailing = false
        const verifyingAdmission = opening
        opening = false
        const asked = container.state.view?.watermark
        const epoch = container.state.view?.sourceEpoch
        if (asked === undefined) {
          if (verifyingAdmission) void loadRecall(stream)
          return
        }
        const outcome = await readLog(stream, { execution: true }, asked, read.controller.signal)
        if (!ownsRead()) return
        if (outcome.status !== "ok") {
          if (verifyingAdmission && outcome.status === "failed" && outcome.error.code !== "unknown_operation") await resyncSelected()
          continue
        }
        if (queued.length > 0) flush()
        if (container.state.view?.sourceEpoch !== epoch) continue
        const applied = container.state.view?.watermark
        if (outcome.watermark === undefined || applied === undefined || outcome.watermark <= applied) {
          if (verifyingAdmission) void loadRecall(stream)
          continue
        }
        const execution = outcome.items.findLast(isLoggedExecution)
        if (execution !== undefined) reconcileLoggedExecution(sessionID, token, [execution])
        await resyncSelected()
      } while (read.trailing && ownsRead())
    } finally {
      if (watermarkRead === read) watermarkRead = undefined
    }
  }

  const reconcileLoggedExecution = (sessionID: string, token: number, events: readonly unknown[]) => {
    const view = container.state.view
    if (token !== selectionToken || view?.id !== sessionID) return
    const logged = events.flatMap((event) => {
      const { sourceEpoch } = readEventSequence(event)
      if (sourceEpoch !== undefined && view.sourceEpoch !== sourceEpoch) return []
      const type = typeof event === "object" && event !== null ? Reflect.get(event, "type") : undefined
      if (typeof type !== "string" || type === "log.synced") return []
      const seq = sessionLogPosition(event, sessionID)
      return typeof seq === "number" ? [{ event, type, seq }] : []
    })
    const newest = logged.findLast((event) => event.type.startsWith("session.execution."))
    if (newest === undefined || newest.type === "session.execution.started") return
    const watermark = view.watermark
    if (watermark !== undefined && logged.every((event) => event.seq < watermark)) return
    foregroundEnds += 1
    setState({ view: applySessionEvent(view, newest.event, now()) })
  }

  /** Reads one page of the selected durable log views after a cursor. Items keep Session sequence order and the watermark is the log position when the page was read. */
  const readLogPage = async (
    stream: LiveStream,
    views: { readonly recall?: boolean; readonly lifecycle?: boolean; readonly execution?: boolean },
    after: number | undefined,
    signal: AbortSignal,
  ): Promise<Exclude<RemoteRequestOutcome, { status: "ok" }> | { readonly status: "ok"; readonly items: readonly unknown[]; readonly next?: number; readonly watermark?: number }> => {
    const { owner, sessionID } = stream
    const sourceEpoch = container.state.view?.sourceEpoch
    const owns = () => !signal.aborted && ownsStream(stream) && container.state.view?.sourceEpoch === sourceEpoch
    if (!owns()) return { status: "unavailable", reason: "cancelled" }
    const outcome = await owner.request("session.log.read", { sessionID, signal, input: { ...views, ...(after === undefined ? {} : { after }) } })
    if (!owns()) return { status: "unavailable", reason: "cancelled" }
    if (outcome.status !== "ok") return outcome
    const data = typeof outcome.value === "object" && outcome.value !== null ? Reflect.get(outcome.value, "data") : undefined
    const items = typeof data === "object" && data !== null ? Reflect.get(data, "items") : undefined
    if (!Array.isArray(items)) return { status: "failed", error: { code: "invalid_message", message: "The log read returned no items" } }
    const next = Reflect.get(data as object, "next")
    const watermark = Reflect.get(data as object, "watermark")
    if (typeof next === "number" && after !== undefined && next <= after) return { status: "failed", error: { code: "invalid_message", message: "The log read cursor did not advance" } }
    return { status: "ok", items, ...(typeof next === "number" ? { next } : {}), ...(typeof watermark === "number" ? { watermark } : {}) }
  }

  /** Follows `next` after a cursor until the page chain ends or passes `through`. */
  const readLog = async (
    stream: LiveStream,
    views: { readonly recall?: boolean; readonly lifecycle?: boolean; readonly execution?: boolean },
    after?: number,
    signal = selectionReads.signal,
    through = Number.POSITIVE_INFINITY,
  ): Promise<(Exclude<RemoteRequestOutcome, { status: "ok" }> & { readonly items: readonly unknown[] }) | { readonly status: "ok"; readonly items: readonly unknown[]; readonly watermark?: number }> => {
    const items: unknown[] = []
    let cursor = after
    for (;;) {
      const page = await readLogPage(stream, views, cursor, signal)
      if (page.status !== "ok") return { ...page, items }
      for (const item of page.items) if (through === Number.POSITIVE_INFINITY || loggedSequence(item) <= through) items.push(item)
      if (page.next === undefined || page.next >= through) return { status: "ok", items, ...(page.watermark === undefined ? {} : { watermark: page.watermark }) }
      cursor = page.next
    }
  }

  const loadRecall = async (stream: LiveStream) => {
    const { sessionID } = stream
    const views = { recall: true, lifecycle: true }
    let recall = 0
    let other = 0
    const counted = (items: readonly unknown[]) => {
      const receipts = items.filter(isLoggedRecall).length
      recall += receipts
      other += items.length - receipts
      return items
    }
    const show = (items: readonly unknown[]) => {
      if (!ownsStream(stream)) return
      const view = container.state.view
      if (view?.id !== sessionID) return
      const folded = applyLogEvents(view, items)
      if (folded !== view) setState({ view: folded })
    }
    const complete = () => show([{ type: "session.recall.older_read" }])
    const missing = (outcome: RemoteRequestOutcome) => {
      if (outcome.status === "unavailable" && outcome.reason === "cancelled") return
      show([{ type: "session.recall.older_missing" }])
    }
    if (container.state.view?.id === sessionID && container.state.view.recall?.whole) show([{ type: "session.recall.older_reading" }])
    const first = await readLogPage(stream, views, undefined, selectionReads.signal)
    if (first.status !== "ok") return missing(first)
    counted(first.items)
    if (first.next === undefined) {
      show(first.items)
      return complete()
    }
    if (first.watermark === undefined) {
      show(first.items)
      const rest = await readLog(stream, views, first.next)
      show(rest.items)
      return rest.status === "ok" ? complete() : missing(rest)
    }
    let high = first.watermark
    let span = newestLogSpan
    while (high > first.next) {
      if (recall >= selectedLogRowLimit && other >= selectedLogRowLimit) return show([{ type: "session.recall.older_left_out" }, { type: "session.recall.older_read" }])
      const low = Math.max(first.next, high - span)
      const window = await readLog(stream, views, low, selectionReads.signal, high === first.watermark ? Number.POSITIVE_INFINITY : high)
      show(counted(window.items))
      if (window.status !== "ok") {
        show(first.items)
        return missing(window)
      }
      high = low
      span = Math.min(span * 2, selectedLogRowLimit)
    }
    show(first.items)
    complete()
  }

  const reconcileLogAfter = async (stream: LiveStream, after: number) => {
    const { sessionID, token } = stream
    const outcome = await readLog(stream, { execution: true }, after)
    if (outcome.status !== "ok" || !ownsStream(stream)) return
    const execution = outcome.items.findLast(isLoggedExecution)
    if (execution !== undefined) reconcileLoggedExecution(sessionID, token, [execution])
  }

  const resyncSelected = (repair = true): Promise<void> => {
    const owner = transport
    const sessionID = container.state.activeSessionID
    const token = selectionToken
    if (hydration !== undefined && hydration.sessionID === sessionID && hydration.owns()) {
      if (repair) hydration.repair = true
      return hydration.completion.promise
    }
    if (!owner || !sessionID || subscribedSessionID !== sessionID || selectionReadyToken !== token) return Promise.resolve()
    const stream = liveStream(owner, sessionID, token)
    if (stream === undefined || !ownsStream(stream)) return Promise.resolve()
    if (resyncRead && sameStream(resyncRead.stream, stream)) {
      if (repair) resyncRead.again = true
      return resyncRead.run
    }
    const read = { stream, run: Promise.resolve(), again: false }
    resyncRead = read
    read.run = Promise.resolve().then(async () => {
      try {
        do {
          if (!ownsStream(stream)) return
          read.again = false
          const reloaded = await reloadSnapshot(stream)
          if (!ownsStream(stream)) return
          if (read.again) continue
          if (reloaded !== "applied") return
          resetSubscriptionLossRetries(owner, sessionID)
          await Promise.all([loadSessionReads(sessionID, token), loadPendingInputs(owner, sessionID, token), loadReview(owner, sessionID, token)])
        } while (read.again)
      } finally { if (resyncRead === read) resyncRead = undefined }
    })
    return read.run
  }

  const reloadMessages = () => resyncSelected(false)

  const createSession = async (attempt: SessionCreation, reconcile: boolean) => {
    const active = transport
    if (active === undefined || container.state.transport.kind !== "open" || container.state.connection.kind === "offline" || container.state.activeDeviceID !== attempt.deviceID) {
      latency.recordCreation("unavailable", active === undefined || container.state.transport.kind !== "open" ? "transport" : container.state.connection.kind === "offline" ? "offline" : "device")
      setState({ sessionCreation: { ...attempt, status: attempt.status === "unknown" ? "unknown" : "failed", message: "Connect to the same machine before creating this session." } })
      return undefined
    }
    latency.recordCreation(reconcile ? "reconciling" : "started")
    setState({ sessionCreation: { ...attempt, status: "creating", message: undefined } })
    const owns = () => {
      if (isCurrentConnection(active) && container.state.sessionCreation?.id === attempt.id) return true
      latency.recordCreation("connection-changed")
      return false
    }
    const accept = async (value: unknown) => {
      const data = typeof value === "object" && value !== null ? Reflect.get(value, "data") : undefined
      const session = readSessionInfo(data)
      const parentID = typeof data === "object" && data !== null ? Reflect.get(data, "parentID") : undefined
      if (!session || session.id !== attempt.id || session.directory !== attempt.workspace.directory || session.projectID !== attempt.workspace.projectID || parentID !== undefined) {
        latency.recordCreation("mismatch")
        setState({ sessionCreation: { ...attempt, status: "unknown", message: "The returned session does not match this workspace. Check Sessions before retrying." } })
        return undefined
      }
      latency.recordCreation("accepted")
      openRootInfo = session
      if (!container.state.sessionGroups.some((group) => group.id === attempt.workspace.id)) setState({ sessionGroups: [...container.state.sessionGroups, attempt.workspace] })
      if (container.state.selectedWorkspaceID !== attempt.workspace.id) {
        sessionsToken += 1
        sessionPages = []
        setState({ selectedWorkspaceID: attempt.workspace.id, sessions: [session], advertised: [session.id], sessionListStatus: "ready", sessionHasNext: false, sessionHasPrevious: false,
          selectedSessionInfo: session })
      }
      syncSessionTitle(session.id, session.title)
      await selectSession(session.id, session)
      if (!owns() || container.state.activeSessionID !== session.id) return undefined
      if (attempt.prompt !== undefined) {
        const sent = "command" in attempt.prompt
          ? await api.runCommand({ ...attempt.prompt, delivery: "steer" })
          : await api.sendPrompt({ ...attempt.prompt, delivery: "steer" })
        if (!sent) {
          setState({ sessionCreation: { ...attempt, status: "failed", message: container.state.uploadError ?? "The first message could not be sent. Retry to submit it to this Session." } })
          return undefined
        }
      }
      setState({ sessionCreation: undefined })
      return session.id
    }
    if (reconcile) {
      const existing = await active.request("session.get", { sessionID: attempt.id })
      if (!owns()) return undefined
      if (existing.status === "ok") return accept(existing.value)
      if (existing.status !== "failed" || existing.error.code !== "not_found") {
        latency.recordCreation("unknown", outcomeCause(existing))
        setState({ sessionCreation: { ...attempt, status: "unknown", message: describeOutcome(existing, "Session check") } })
        return undefined
      }
    }
    const outcome = await active.request("session.create", { workspaceID: attempt.workspace.id, input: { id: attempt.id,
      ...(attempt.agent === undefined ? {} : { agent: attempt.agent }), ...(attempt.model === undefined ? {} : { model: attempt.model }) } })
    if (!owns()) return undefined
    if (outcome.status === "ok") return accept(outcome.value)
    latency.recordCreation(outcome.status === "unknown" ? "unknown" : "failed", outcomeCause(outcome))
    setState({ sessionCreation: { ...attempt, status: outcome.status === "unknown" ? "unknown" : "failed", message: describeOutcome(outcome, "Session creation") } })
    return undefined
  }

  type SendProgress = {
    refused?: boolean
    mutation: PendingMutation
    readonly evidenceCurrent?: () => boolean
    readonly admittedFrom: number
    readonly deviceID: string
    readonly files?: readonly FileAttachmentInput[]
    readonly stagedText?: boolean
    readonly prerequisites: readonly { readonly operation: RemoteOperation; readonly input: Readonly<Record<string, unknown>>; readonly force?: boolean; completed: boolean; attempted: boolean }[]
    uploaded?: readonly FileAttachmentInput[]
    uploadedAt?: number
    uploadsReady: boolean
    running?: Promise<void>
    retryAttempt: number
    cancelRetry?: () => void
    needsResume?: boolean
    delivered?: boolean
  }
  const sends = new Map<string, SendProgress>()
  const placementReady = (sessionID: string | undefined) => sessionID !== undefined && container.state.activeSessionID === sessionID &&
    boundPlacement(container.state.selectedSessionInfo?.id === sessionID ? container.state.selectedSessionInfo.scope : undefined,
      container.state.view?.id === sessionID ? container.state.view.scope : undefined)
  const placementStandalone = (sessionID: string | undefined) => sessionID !== undefined &&
    standalonePlacement(container.state.selectedSessionInfo?.id === sessionID ? container.state.selectedSessionInfo.scope : undefined,
      container.state.view?.id === sessionID ? container.state.view.scope : undefined)
  const sendPreparation = new Map<string, Promise<void>>()
  const holdsSends = (progress: SendProgress) => sends.get(progress.mutation.id) === progress && !progress.delivered && !progress.refused && progress.mutation.state === "sending"
  const sameSendTarget = (left: SendProgress, right: SendProgress) => left.deviceID === right.deviceID && left.mutation.sessionID === right.mutation.sessionID
  const waitsForEarlierSend = (progress: SendProgress) => {
    const ordered = [...sends.values()]
    return ordered.slice(0, ordered.indexOf(progress)).some((other) => sameSendTarget(other, progress) && holdsSends(other))
  }
  const releaseLaterSends = (released: SendProgress) => {
    for (const progress of sends.values()) {
      if (sameSendTarget(progress, released) && holdsSends(progress) && !progress.running && !progress.cancelRetry) void progressSend(progress)
    }
  }

  const sendMutationsForDevice = (deviceID: string | undefined) =>
    deviceID === undefined ? [] : [...sends.values()].filter((progress) => progress.deviceID === deviceID).map((progress) => progress.mutation)

  const withUnsyncedSendMessages = (sessionID: string, view: SessionView): SessionView => {
    const unsynced = container.state.mutations.flatMap((mutation): RemoteMessageView[] => {
      if (mutation.kind !== "prompt" && mutation.kind !== "command" || mutation.sessionID !== sessionID || view.messages.some((message) => message.id === mutation.id)) return []
      const text = mutationText(mutation)
      if (typeof text !== "string") return []
      return [{ kind: "user", id: mutation.id, text,
        delivery: mutation.input.delivery === "queue" ? "queue" : "steer", state: "pending", created: mutation.created ?? now() }]
    })
    return unsynced.length === 0 ? view : { ...view, messages: [...view.messages, ...unsynced] }
  }

  const settleConfirmedSends = (sessionID: string, messages: readonly RemoteMessageView[]) => {
    const confirmed = new Set(messages.flatMap((message) =>
      message.kind === "user" && message.state !== "pending" || message.kind === "synthetic" && !message.pending ? [message.id] : []))
    if (confirmed.size === 0) return
    const resolved = container.state.mutations.filter((mutation) =>
      (mutation.kind === "prompt" || mutation.kind === "command") && mutation.sessionID === sessionID && confirmed.has(mutation.id) &&
      (!sends.has(mutation.id) || confirmSend(mutation.id)))
    if (resolved.length === 0) return
    for (const mutation of resolved) if (!container.state.justSent?.[sessionID]?.stop) forgetJustSent(sessionID, mutation.id)
    setState({
      mutations: container.state.mutations.filter((mutation) => !resolved.includes(mutation)),
      mutationToasts: container.state.mutationToasts?.filter((toast) => !resolved.some((mutation) => mutation.id === toast.id)),
    })
  }

  const returnToDraft = (progress: SendProgress, reason: string, phase: PendingMutation["phase"]) => {
    const mutation = progress.mutation
    if (progress.evidenceCurrent) return finishMutation(mutation.id, "failed", reason, "evidence")
    const text = mutationText(mutation)
    if (progress.files?.length || !text) {
      finishMutation(mutation.id, "failed", reason, phase)
      return
    }
    dismissSend(mutation.id)
    const draft = container.state.drafts[mutation.sessionID]
    setState({
      drafts: { ...container.state.drafts, [mutation.sessionID]: draft ? `${text}\n${draft}` : text },
      mutationToasts: [...(container.state.mutationToasts ?? []), { id: mutation.id, label: mutation.label, state: "failed" as const, detail: reason, sessionID: mutation.sessionID }].slice(-3),
    })
  }

  const dismissSend = (id: string) => {
    const progress = sends.get(id)
    if (progress) forgetJustSent(progress.mutation.sessionID, id)
    progress?.cancelRetry?.()
    sends.delete(id)
    if (progress) releaseLaterSends(progress)
    setState({
      mutations: container.state.mutations.filter((entry) => entry.id !== id),
      mutationToasts: (container.state.mutationToasts ?? []).filter((entry) => entry.id !== id),
      ...(progress === undefined || progress.deviceID !== container.state.activeDeviceID || container.state.view?.id !== progress.mutation.sessionID ? {} : {
        view: {
          ...container.state.view,
          messages: container.state.view.messages.filter((message) => message.id !== id || message.kind !== "user" || message.state !== "pending"),
        },
      }),
    })
  }

  const confirmSend = (id: string) => {
    const progress = sends.get(id)
    if (!progress || progress.deviceID !== container.state.activeDeviceID || progress.mutation.kind !== "prompt" && progress.mutation.kind !== "command" ||
      !progress.prerequisites.every((step) => step.completed) || container.state.mutations.find((mutation) => mutation.id === id)?.phase === "preparing") return false
    const sessionID = progress.mutation.sessionID
    const sent = container.state.justSent?.[sessionID]
    if (sent?.id === id) container.setState(previous => ({ ...previous, justSent: { ...previous.justSent, [sessionID]: { ...sent, admitted: true } } }))
    progress.cancelRetry?.()
    progress.cancelRetry = undefined
    sends.delete(id)
    releaseLaterSends(progress)
    return true
  }

  const scheduleSendRetry = (progress: SendProgress) => {
    if (sends.get(progress.mutation.id) !== progress) return
    progress.cancelRetry?.()
    const delay = Math.min(sendRetryCapMs, sendRetryBaseMs * 2 ** Math.min(progress.retryAttempt, 6))
    progress.retryAttempt += 1
    progress.cancelRetry = schedule(() => {
      progress.cancelRetry = undefined
      if (sends.get(progress.mutation.id) !== progress) return
      void progressSend(progress)
    }, delay)
  }

  const resumeSends = () => {
    const deviceID = container.state.activeDeviceID
    const sessionID = container.state.activeSessionID
    if (deviceID === undefined || sessionID === undefined || container.state.transport.kind !== "open" ||
      container.state.connection.kind === "offline" || reconcilingSession?.token === selectionToken ||
      subscribedSessionID !== sessionID || !placementReady(sessionID)) return
    for (const progress of sends.values()) {
      if (progress.deviceID !== deviceID || progress.mutation.sessionID !== sessionID) continue
      progress.cancelRetry?.()
      progress.cancelRetry = undefined
      progress.retryAttempt = 0
      if (progress.running) progress.needsResume = true
      else void progressSend(progress)
    }
  }

  const admitCommand = async (progress: SendProgress, input: Readonly<Record<string, unknown>>) => {
    const mutation = progress.mutation
    const sessionID = mutation.sessionID
    const stream = transport && liveStream(transport, sessionID, selectionToken)
    const epoch = container.state.view?.sourceEpoch
    const watermark = container.state.view?.watermark
    const location = catalogLocation(container.state.selectedSessionInfo)
    const current = () => stream && ownsStream(stream) && sends.get(mutation.id) === progress && mutation === progress.mutation &&
      progress.deviceID === container.state.activeDeviceID && container.state.transport.kind === "open" && container.state.connection.kind === "connected" &&
      container.state.live?.status === "live" && container.state.live.verified && !hydration && placementReady(sessionID) &&
      container.state.view?.sourceEpoch === epoch && container.state.view?.watermark === watermark &&
      container.state.selectedSessionInfo?.id === sessionID && !container.state.selectedSessionInfo.archived &&
      catalogLocation(container.state.selectedSessionInfo) === location
    const outcome = await request(mutation, { sessionID, input })
    if (outcome.status !== "unknown" || !outcome.localDeadline || !stream || !epoch || watermark === undefined || !location || !current()) return outcome
    if (!await loadPendingInputs(stream.owner, sessionID, stream.token) || !current()) return outcome
    if (await reloadSnapshot(stream) !== "applied" || !current()) return outcome
    return request(mutation, { sessionID, input })
  }

  const progressSend = (progress: SendProgress, manual = false): Promise<void> => {
    if (progress.running) return progress.running
    if (!manual && (heldSend(progress.mutation) || progress.mutation.phase === "evidence")) return Promise.resolve()
    const sessionID = progress.mutation.sessionID
    const token = selectionToken
    const key = JSON.stringify([progress.deviceID, sessionID])
    const previous = sendPreparation.get(key)
    const prepared = Promise.withResolvers<void>()
    sendPreparation.set(key, prepared.promise)
    const owns = () => sends.get(progress.mutation.id) === progress && progress.deviceID === container.state.activeDeviceID &&
      token === selectionToken && placementReady(sessionID) && container.state.transport.kind === "open" &&
      container.state.connection.kind !== "offline"
    const checked = (started = false) => {
      if (!owns()) {
        if (started && progress.evidenceCurrent && sends.get(progress.mutation.id) === progress)
          finishMutation(progress.mutation.id, "failed", "Connection interrupted before the prompt was sent.", "evidence")
        return false
      }
      if (!progress.evidenceCurrent || progress.evidenceCurrent()) return true
      finishMutation(progress.mutation.id, progress.mutation.state === "unknown" ? "unknown" : "failed", "Recorded evidence changed or left this Session. Check the history before asking again.", "evidence")
      return false
    }
    const run = (async () => {
      try {
        await previous
        if (!checked() || waitsForEarlierSend(progress)) return
        progress.cancelRetry?.()
        progress.cancelRetry = undefined
        progress.mutation = { ...progress.mutation, state: "sending", phase: progress.mutation.phase === "evidence" ? "preparing" : progress.mutation.phase, detail: undefined }
        setState({ mutations: container.state.mutations.map((entry) => entry.id === progress.mutation.id ? progress.mutation : entry) })
        if (progress.uploadedAt !== undefined && now() - progress.uploadedAt >= RemoteLimits.attachmentTtlMs && progress.files?.some((file) => file.uri.startsWith("data:"))) progress.uploadsReady = false
        const reusedUploads = progress.uploadsReady
        if (!progress.uploadsReady) {
          const uploaded = await prepareUploads(sessionID, progress.files, token, progress.mutation.id)
          if (uploaded instanceof AttachmentRefused) {
            if (sends.get(progress.mutation.id) === progress)
              finishMutation(progress.mutation.id, "failed", uploaded.message, progress.evidenceCurrent ? "evidence" : "admitting")
            return
          }
          progress.uploaded = uploaded
          if (progress.files !== undefined && progress.uploaded === undefined) {
            if (progress.evidenceCurrent) {
              if (sends.get(progress.mutation.id) === progress) finishMutation(progress.mutation.id, "failed", "Attachment upload did not complete.", "evidence")
              return
            }
            if (owns()) scheduleSendRetry(progress)
            return
          }
          progress.uploadsReady = true
          progress.uploadedAt = now()
        }
        for (const prerequisite of progress.prerequisites) {
          if (!checked(true)) return
          const view = container.state.view
          const model = readModelRef(prerequisite.input.model)
          if (prerequisite.completed) {
            if (prerequisite.operation === "session.switchModel") {
              const selected = container.state.selectedSessionInfo
              const knownModel = selected?.id === sessionID && selected.model !== undefined
                ? selected.model
                : view?.id === sessionID ? view.model : undefined
              const modelChanged = knownModel === undefined || model === undefined || model.id !== knownModel.id || model.providerID !== knownModel.providerID ||
                model.variant !== knownModel.variant || model.profile !== knownModel.profile
              if (modelChanged) {
                if (prerequisite.force) {
                  if (sends.get(progress.mutation.id) === progress) finishMutation(progress.mutation.id, "failed", "Model switch refused. Another client changed the Session model before this input was admitted.", "preparing")
                  return
                }
                prerequisite.completed = false
              }
            }
            const agentChanged = prerequisite.operation === "session.switchAgent" && prerequisite.input.agent !== view?.agent
            if (agentChanged) prerequisite.completed = false
            if (prerequisite.completed) continue
          }
          if (!prerequisite.attempted &&
            (prerequisite.operation === "session.switchAgent" && prerequisite.input.agent === view?.agent ||
              prerequisite.operation === "session.switchModel" && !prerequisite.force && model !== undefined && model.id === view?.model?.id &&
              model.providerID === view.model.providerID && model.variant === view.model.variant && model.profile === view.model.profile)) {
            prerequisite.completed = true
            continue
          }
          prerequisite.completed = false
          prerequisite.attempted = true
          progress.mutation = { ...progress.mutation, state: "sending", phase: "preparing" }
          const outcome = await request(progress.mutation, { sessionID, operation: prerequisite.operation, input: prerequisite.input, retain: true })
          if (prerequisite.operation === "session.switchModel" && (outcome.status === "unknown" ||
            outcome.status === "failed" && !transientModelSwitchFailures.has(outcome.error.code))) {
            if (sends.get(progress.mutation.id) === progress) finishMutation(progress.mutation.id, outcome.status, outcome.status === "unknown"
              ? `Model switch unconfirmed. ${outcome.error.message} Check the Session before retrying.`
              : `Model switch refused. ${outcome.error.message}`, progress.evidenceCurrent ? "evidence" : "preparing")
            return
          }
          if (outcome.status === "failed" && outcome.error.code === "disk_full") {
            if (sends.get(progress.mutation.id) === progress) returnToDraft(progress, outcome.error.message, "preparing")
            return
          }
          if (outcome.status !== "ok") {
            if (progress.evidenceCurrent) {
              if (sends.get(progress.mutation.id) === progress) finishMutation(progress.mutation.id, outcome.status === "failed" ? "failed" : "unknown", describeOutcome(outcome, "Prompt"), "evidence")
              return
            }
            if (owns()) scheduleSendRetry(progress)
            return
          }
          prerequisite.completed = true
          if (owns() && container.state.view) {
            if (prerequisite.operation === "session.switchModel" && model !== undefined) setState({ view: { ...container.state.view, model },
              confirmedModelSwitches: recordConfirmedModelSwitch(container.state.confirmedModelSwitches, sessionID, model),
              ...(container.state.selectedSessionInfo?.id === sessionID ? { selectedSessionInfo: { ...container.state.selectedSessionInfo, model } } : {}) })
            if (prerequisite.operation === "session.switchAgent" && typeof prerequisite.input.agent === "string") setState({ view: { ...container.state.view, agent: prerequisite.input.agent } })
          }
        }
        if (!checked(true)) return
        const input = { ...progress.mutation.input, ...(progress.files === undefined ? {} : { files: progress.stagedText ? progress.uploaded?.slice(0, -1) : progress.uploaded }),
          ...(progress.stagedText ? { text: "", textUpload: progress.uploaded?.at(-1)?.uri } : {}) }
        progress.mutation = { ...progress.mutation, state: "sending", phase: "admitting" }
        const admission = progress.mutation.kind === "command"
          ? await admitCommand(progress, input)
          : await request(progress.mutation, { sessionID, input })
        if (admission.status === "ok") {
          progress.delivered = true
          if (progress.mutation.kind === "prompt") latency.recordClient("prompt.admit", monotonicNow() - progress.admittedFrom)
          const sent = container.state.justSent?.[sessionID]
          if (sent?.id === progress.mutation.id) {
            if (matchesAdmission(admission.value, progress.mutation)) setState({ justSent: { ...container.state.justSent, [sessionID]: { ...sent, woken: true } } })
            else forgetJustSent(sessionID, sent.id)
          }
          return
        }
        if (admission.status === "failed" && admission.error.code === "disk_full") {
          if (sends.get(progress.mutation.id) === progress) returnToDraft(progress, admission.error.message, "admitting")
          return
        }
        if (progress.evidenceCurrent) {
          if (sends.get(progress.mutation.id) === progress) finishMutation(progress.mutation.id, admission.status === "failed" ? "failed" : "unknown", describeOutcome(admission, "Prompt"), "evidence")
          return
        }
        progress.refused = progress.mutation.kind === "skill" && admission.status === "failed" && !transientModelSwitchFailures.has(admission.error.code)
        const refreshUploads = reusedUploads && admission.status === "failed" && admission.error.code === "invalid_message" && progress.files?.some((file) => file.uri.startsWith("data:")) === true
        if (refreshUploads) {
          progress.uploadsReady = false
        } else if ((progress.mutation.kind === "prompt" || progress.mutation.kind === "command") &&
          admission.status === "failed" && !transientModelSwitchFailures.has(admission.error.code)) {
          if (sends.get(progress.mutation.id) === progress) finishMutation(progress.mutation.id, "failed", admission.error.message, "admitting")
          return
        } else if (admission.status === "unknown" && (progress.mutation.kind === "command" || progress.mutation.kind === "prompt" && owns())) {
          if (sends.get(progress.mutation.id) === progress) finishMutation(progress.mutation.id, "unknown", describeOutcome(admission, progress.mutation.label), "admitting")
          return
        }
        if (owns()) scheduleSendRetry(progress)
      } catch {
        if (progress.mutation.kind === "command" && progress.mutation.phase === "admitting") {
          if (sends.get(progress.mutation.id) === progress) finishMutation(progress.mutation.id, "unknown", "The command receipt could not be confirmed.", "admitting")
          return
        }
        if (progress.evidenceCurrent) {
          if (sends.get(progress.mutation.id) === progress) {
            const admitting = progress.mutation.phase === "admitting"
            finishMutation(progress.mutation.id, admitting ? "unknown" : "failed", admitting ? "The prompt receipt was lost." : "Prompt preparation failed.", "evidence")
          }
          return
        }
        if (owns()) scheduleSendRetry(progress)
      } finally {
        prepared.resolve()
        if (sendPreparation.get(key) === prepared.promise) sendPreparation.delete(key)
      }
    })()
    progress.running = run
    void run.then(() => {
      progress.running = undefined
      if (!holdsSends(progress)) releaseLaterSends(progress)
      if (progress.needsResume && sends.get(progress.mutation.id) === progress) {
        progress.needsResume = false
        void progressSend(progress)
      }
    })
    return run
  }

  const acceptSend = (mutation: PendingMutation, input: { readonly files?: readonly FileAttachmentInput[]; readonly agent?: string; readonly model?: ModelRefView; readonly forceModelSwitch?: boolean; readonly stagedText?: string; readonly evidenceCurrent?: () => boolean }) => {
    if (sends.has(mutation.id) || placementStandalone(mutation.sessionID) || container.state.activeDeviceID === undefined) return false
    if (input.model) mutation = { ...mutation, requestedModel: input.model }
    const view = container.state.view ?? createSessionView(mutation.sessionID)
    const progress: SendProgress = {
      mutation,
      evidenceCurrent: input.evidenceCurrent,
      admittedFrom: monotonicNow(),
      deviceID: container.state.activeDeviceID,
      files: input.stagedText === undefined ? input.files : [...input.files ?? [], { uri: `data:text/plain;base64,${input.stagedText}`, name: "prompt.txt" }],
      stagedText: input.stagedText !== undefined,
      prerequisites: [
        ...(input.agent !== undefined ? [{ operation: "session.switchAgent" as const, input: { agent: input.agent } }] : []),
        ...(input.model !== undefined
          ? [{ operation: "session.switchModel" as const, input: { model: input.model }, ...(input.forceModelSwitch ? { force: true } : {}) }] : []),
      ].map((step) => ({ ...step, completed: false, attempted: false })),
      uploadsReady: input.files === undefined && input.stagedText === undefined,
      retryAttempt: 0,
    }
    sends.set(mutation.id, progress)
    if ((mutation.kind === "prompt" || mutation.kind === "command") && !reportedRunning(mutation.sessionID) && !container.state.justSent?.[mutation.sessionID]?.foreground)
      setState({ justSent: { ...container.state.justSent, [mutation.sessionID]: { id: mutation.id, stop: false, woken: false, origin: foregroundOrigin(mutation.sessionID) } } })
    if ((mutation.kind === "prompt" || mutation.kind === "command") && pendingRead?.sessionID === mutation.sessionID) pendingRead.retained.add(mutation.id)
    setState({
      mutations: [...container.state.mutations, mutation],
      ...(mutation.kind !== "prompt" && mutation.kind !== "command" ? {} : { view: { ...view, messages: [...view.messages, {
        kind: "user" as const, id: mutation.id, text: mutationText(mutation)!,
        delivery: mutation.input.delivery === "queue" ? "queue" as const : "steer" as const,
        state: "pending" as const, created: mutation.created ?? now(),
      }] } }),
    })
    void progressSend(progress)
    return true
  }

  const disconnectDevice = (retainMachineOffline = false, offlinePatch?: Partial<RemoteStoreState>) => {
    batch(() => {
      selectionReads.abort()
      cancelSnapshotWork()
      clearPendingLatency()
      latency.clear()
      goalsInFlight.clear()
      submittedGoals.clear()
      if (!retainMachineOffline) {
        offlineDeviceID = undefined
        endOfflineEpisode()
      }
      setState({ justSent: undefined })
      clearImageSources()
      stopTeamReads()
      cancelUpload("Attachment upload was cancelled by disconnection. Files were not sent.")
      accountToken += 1
      if (offlinePatch === undefined) clearCatalogs()
      if (offlinePatch !== undefined) invalidateCatalogReads()
      cancelStatusReload?.()
      cancelStatusReload = undefined
      cancelSessionsFrameWindow?.()
      cancelSessionsFrameWindow = undefined
      sessionsFrameQueued = false
      resetCapturedRefresh()
      resetTaskCosts()
      resetSessionUsage()
      statusReloadLocal = false
      carouselRefreshPending = false
      carouselRevision += 1
      const active = transport
      clearSubscriptionResubscribe()
      resetSubscriptionLossRetries(active)
      transport = undefined
      lastStatusKind = "idle"
      connectionOpened = false
      active?.close(1000, "disconnected")
      cancelSearch?.()
      if (offlinePatch === undefined) {
        sessionPages = []
        openRootInfo = undefined
      }
      subscribedSessionID = undefined
      discardBatch()
      sessionsToken += 1
      for (const jobID of Array.from(compactionWaiters.keys())) settleCompaction(jobID, "unknown")
      endScope({
        activeDeviceID: undefined,
        transport: { kind: "idle" },
        telemetryConsent: { status: "loading" },
        advertised: [],
        sessions: [],
        carouselSessions: [],
        carouselStatus: "idle",
        sessionRowsStale: false,
        sessionGroups: [],
        selectedWorkspaceID: undefined,
        selectedSessionInfo: undefined,
        sessionUsage: undefined,
        sessionListStatus: "idle",
        sessionListNotice: undefined,
        sessionPageLoading: false,
        sessionPaginationLoading: false,
        sessionHasNext: false,
        sessionHasPrevious: false,
        drafts: {},
        queuedPromptDrafts: {},
        promptDraftFocus: undefined,
        confirmedModelSwitches: {},
        mutations: container.state.mutations.filter((mutation) => !isGoalSetting(mutation)),
        mutationToasts: [],
        sessionCreation: undefined,
        activeSessionID: undefined,
        view: undefined,
        live: undefined,
        team: undefined, familyActivity: undefined, todos: undefined,
        teamCues: [],
        lastRelayDrop: undefined,
        connection: container.state.owner === undefined ? { kind: "signed-out" } : deviceConnection(container.state.devices.length),
        ...offlinePatch,
      })
      endAlerts(retainMachineOffline)
    })
  }

  /**
   * The machine's last Session list stays readable while its agent is gone. The
   * disconnect clears the list, so the selected device's last list is restored
   * read-only.
   */
  const holdMachineOffline = (deviceID: string, name: string, retainMachineOffline: boolean) => {
    const creation = container.state.sessionCreation
    const retainedTeam = container.state.team === undefined
      ? undefined
      : { ...container.state.team, pageLoading: false, refreshing: false, sideChatLoading: false, economicsUnsupported: false, accountingUnsupported: false }
    batch(() => {
      disconnectDevice(retainMachineOffline, {
        activeDeviceID: deviceID,
        advertised: container.state.advertised,
        sessions: container.state.sessions,
        sessionGroups: container.state.sessionGroups,
        selectedWorkspaceID: container.state.selectedWorkspaceID,
        sessionListStatus: "ready",
        sessionPageLoading: false,
        sessionPaginationLoading: false,
        sessionHasNext: false,
        sessionHasPrevious: false,
        carouselSessions: container.state.carouselSessions,
        carouselStatus: container.state.carouselStatus,
        sessionStatus: container.state.sessionStatus,
        telemetryConsent: container.state.telemetryConsent,
        drafts: container.state.drafts,
        queuedPromptDrafts: container.state.queuedPromptDrafts,
        promptDraftFocus: container.state.promptDraftFocus,
        activeSessionID: container.state.activeSessionID,
        selectedSessionInfo: container.state.selectedSessionInfo,
        view: container.state.view,
        live: container.state.live,
        history: container.state.history,
        todos: container.state.todos,
        team: retainedTeam,
        familyActivity: container.state.familyActivity,
        mutations: sendMutationsForDevice(deviceID),
        sessionCreation: creation?.status === "creating"
          ? { ...creation, status: "unknown", message: "The machine went offline before creation settled. Check or retry this session explicitly." }
          : creation,
        connection: { kind: "offline", deviceName: name },
        transport: { kind: "idle" },
      })
      offlineDeviceID = deviceID
    })
  }

  const endOfflineEpisode = () => {
    cancelOfflineProbe?.()
    cancelOfflineProbe = undefined
    stopOfflineWakeups?.()
    stopOfflineWakeups = undefined
    offlineEpisode = undefined
  }

  const parkOfflineProbe = () => {
    cancelOfflineProbe?.()
    cancelOfflineProbe = undefined
  }

  const offlineProbePaused = () => {
    const navigator = browser && "navigator" in browser ? browser.navigator : undefined
    return pageDocument()?.hidden || (navigator && typeof navigator === "object" && "onLine" in navigator && navigator.onLine === false)
  }

  const wakeOfflineMachine = () => {
    const episode = offlineEpisode
    if (episode === undefined || transport !== undefined || offlineProbePaused()) return
    parkOfflineProbe()
    episode.attempts += 1
    batch(() => {
      api.connect(episode.deviceID)
    })
  }

  const stopAwaitingMachine = () => {
    cancelMachineRead?.()
    cancelMachineRead = undefined
  }

  const awaitMachine = () => {
    stopAwaitingMachine()
    const kind = container.state.connection.kind
    if (container.state.owner === undefined || container.state.activeDeviceID !== undefined) return
    if (kind !== "no-device-enrolled" && kind !== "no-device-selected") return
    if (container.state.devices.some((device) => device.status === "active" && device.online)) return
    const cancel = schedule(() => {
      if (cancelMachineRead !== cancel) return
      cancelMachineRead = undefined
      machineReads += 1
      if (offlineProbePaused()) return awaitMachine()
      void api.load()
    }, Math.min(offlineProbeMs * 2 ** machineReads, offlineProbeCapMs))
    cancelMachineRead = cancel
  }

  const scheduleOfflineProbe = () => {
    parkOfflineProbe()
    const episode = offlineEpisode
    if (episode === undefined || offlineProbePaused()) return
    const cancel = schedule(() => {
      if (cancelOfflineProbe !== cancel || offlineEpisode !== episode) return
      cancelOfflineProbe = undefined
      wakeOfflineMachine()
    }, Math.min(offlineProbeMs * 2 ** episode.attempts, offlineProbeCapMs))
    cancelOfflineProbe = cancel
  }

  const watchOfflineWakeups = () => {
    if (stopOfflineWakeups !== undefined) return
    const page = pageDocument()
    const navigator = browser && "navigator" in browser ? browser.navigator : undefined
    const connection = navigator && typeof navigator === "object" && "connection" in navigator ? navigator.connection : undefined
    const route = connection instanceof EventTarget ? connection : undefined
    const visible = () => offlineProbePaused() ? parkOfflineProbe() : wakeOfflineMachine()
    page?.addEventListener("visibilitychange", visible)
    browser?.addEventListener("offline", parkOfflineProbe)
    browser?.addEventListener("online", wakeOfflineMachine)
    browser?.addEventListener("pageshow", wakeOfflineMachine)
    route?.addEventListener("change", visible)
    stopOfflineWakeups = () => {
      page?.removeEventListener("visibilitychange", visible)
      browser?.removeEventListener("offline", parkOfflineProbe)
      browser?.removeEventListener("online", wakeOfflineMachine)
      browser?.removeEventListener("pageshow", wakeOfflineMachine)
      route?.removeEventListener("change", visible)
    }
  }

  const confirmMachineOnline = (owner?: RemoteTransport) => {
    if (owner !== undefined && (!isCurrentConnection(owner) || owner.status().kind !== "open")) return
    const deviceID = container.state.activeDeviceID
    if (deviceID === undefined) return
    const episode = offlineEpisode
    if (episode !== undefined && episode.deviceID === deviceID) {
      endOfflineEpisode()
      offlineDeviceID = undefined
      setState({ connection: { kind: "connected", deviceName: deviceName(episode.deviceID) } })
      resumeSends()
      return
    }
    if (container.state.connection.kind === "connecting") {
      offlineDeviceID = undefined
      setState({ connection: { kind: "connected", deviceName: deviceName(deviceID) } })
      resumeSends()
    }
  }

  const recordAgentAnswer = (owner: RemoteTransport) => {
    if (!isCurrentConnection(owner) || owner.status().kind !== "open") return
    answeredBy = owner
    confirmMachineOnline(owner)
  }

  const teamCommands = new Set<string>()
  const controlShell = async (shellID: string, action: "stop" | "remove" | "restore" | "restart", expectedPid?: number): Promise<TeamResult> => {
    const owner = transport
    const team = container.state.team
    const job = team?.shells.find(item => item.id === shellID)
    if (!owner || !teamWatching || team?.shellStatus !== "ready" || (action !== "restore" && (!job || (action === "stop") !== (job.status === "running"))) || (expectedPid !== undefined && expectedPid !== job?.pid))
      return { status: "failed", message: "This shell is no longer available for that action." }
    const token = selectionToken
    const key = JSON.stringify([token, team.rootID, shellID])
    if (teamCommands.has(key)) return { status: "failed", message: "A command is already pending for this shell." }
    teamCommands.add(key)
    const outcome = await owner.request("session.team.shell.control", { sessionID: team.rootID, input: { shellID, action }, timeoutMs: 10_000 }).finally(() => teamCommands.delete(key))
    if (token !== selectionToken || !isCurrentConnection(owner) || container.state.team?.rootID !== team.rootID) return { status: "unknown", message: "The family changed; check the shell inventory before retrying." }
    teamShellRead?.controller.abort()
    teamShellRead = undefined
    const reload = loadTeamShells(owner, token, team.rootID)
    if (outcome.status !== "ok") {
      void reload
      return teamActionFailure(outcome, `Shell ${action}`)
    }
    if (action === "restart") {
      const restartedID =
        typeof outcome.value === "object" && outcome.value !== null
          ? Reflect.get(outcome.value, "shellID")
          : undefined
      if (typeof restartedID !== "string" || restartedID.length === 0 || restartedID === shellID) {
        void reload
        return { status: "unknown", message: "No new execution ID was confirmed. Check Shells." }
      }
      await reload.catch(() => {})
      return { status: "ok", message: "", shellID: restartedID }
    }
    void reload
    return { status: "ok", message: "" }
  }
  const dispatchChild = async (childID: string, message?: { readonly text: string; readonly delivery: "steer" | "queue" }): Promise<TeamResult> => {
    const owner = transport
    const team = container.state.team
    const current = team?.tasks.find(task => task.sessionID === childID && task.parentID === team.rootID)
    if (!owner || !teamWatching || team?.status !== "ready" || !current) return { status: "failed", message: "Choose a subagent in the current family." }
    if (current.state === "paused") return { status: "failed", message: "This subagent is paused. Resume it on the machine first." }
    if (message && !message.text.trim()) return { status: "failed", message: "Enter a message to steer the subagent." }
    const token = selectionToken
    const key = JSON.stringify([token, team.rootID, childID])
    if (teamCommands.has(key)) return { status: "failed", message: "A command is pending for this agent." }
    teamCommands.add(key)
    const outcome = await owner.request("session.subagent.message", {
      sessionID: team.rootID, input: message ? { childID, messageID: createMessageID(), ...message } : restartMessage(childID, current.revision), timeoutMs: 10_000,
    }).finally(() => teamCommands.delete(key))
    if (token !== selectionToken || !isCurrentConnection(owner) || container.state.team?.rootID !== team.rootID) return { status: "unknown", message: "The family changed. Check the subagent before retrying." }
    if (outcome.status !== "ok") return teamActionFailure(outcome, message ? "Steer subagent" : "Restart subagent")
    const task = readTeamTask(typeof outcome.value === "object" && outcome.value !== null ? Reflect.get(outcome.value, "data") : undefined)
    if (task?.sessionID !== childID || task.parentID !== team.rootID) return { status: "unknown", message: "The reply did not identify this subagent." }
    applyTeamReply(container.state.team, task)
    return { status: "ok", message: "" }
  }
  const refreshLifecycle = (owner: RemoteTransport) => {
    sessionsToken += 1
    carouselRevision += 1
    carouselRefreshPending = false
    lastCarouselReload = monotonicNow()
    void refreshSessionGroups(owner)
    void loadCarouselSessions(owner, carouselRevision)
    if (container.state.team && teamWatching) void loadTeam(owner, selectionToken, container.state.team.rootID, undefined, "all")
  }

  const reconcileLifecycle = async (owner: RemoteTransport, sessionID: string, commandID?: string, attempt = 0) => {
    const expected = archiveIntents.get(sessionID)
    if (commandID === undefined ? !expected?.checking : !removing.has(sessionID)) return
    const check = `${commandID === undefined ? "archive" : "delete"}:${sessionID}`
    const key = JSON.stringify([container.state.generation, check, commandID ?? expected?.archived, "reconcile"])
    if (teamCommands.has(key) || !isCurrentConnection(owner) || owner.status().kind !== "open") return
    cancelLifecycleCheck(check)
    teamCommands.add(key)
    const result = await owner.request("session.get", { sessionID, timeoutMs: 5_000 }).finally(() => teamCommands.delete(key))
    if (!isCurrentConnection(owner) || isDeletedSession(owner, sessionID)) return
    if (commandID !== undefined) {
      if (!container.state.mutations.some(entry => entry.id === commandID && entry.state === "unknown")) return
      if (result.status === "failed" && result.error.code === "not_found") {
        retireRemovedSession(sessionID)
        return
      }
    } else {
      if (!expected?.checking || archiveIntents.get(sessionID) !== expected) return
      const row = result.status === "ok" && result.value && typeof result.value === "object"
        ? readSessionInfo(Reflect.get(result.value, "data")) : undefined
      if (row?.id === sessionID && expected.archived === row.archived && (!expected.removed || row.removed)) {
        applySessionArchiveState(sessionID, row.archived, row.removed, row.removedAt)
        return
      }
    }
    if (attempt >= 5 || owner.status().kind !== "open") {
      if (commandID !== undefined) finishMutation(commandID, "unknown", "Deletion unconfirmed. Check the original request or reconnect. No new command was sent.")
      return
    }
    lifecycleChecks.set(check, schedule(() => {
      lifecycleChecks.delete(check)
      void reconcileLifecycle(owner, sessionID, commandID, attempt + 1)
    }, 500 * 2 ** attempt))
  }

  const archiveSession = async (sessionID: string, archived: boolean, options?: { readonly removed?: boolean }): Promise<TeamResult> => {
    const removed = archived && options?.removed === true
    const action = archived ? "archive" : "unarchive"
    if (!isRemoteSessionActionAuthorized(action)) return { status: "failed", message: remoteSessionActionUnavailableReason(action) ?? "Session management is unavailable." }
    const owner = transport
    if (!owner || container.state.transport.kind !== "open" || container.state.connection.kind === "offline") return { status: "failed", message: "Connect to the device before changing the session list." }
    if (isDeletedSession(owner, sessionID)) return { status: "failed", message: "This session has already been permanently deleted." }
    if (removingSession(sessionID)) return { status: "failed", message: "This Session is being deleted." }
    const previous = archiveIntents.get(sessionID)
    if (previous && !previous.checking) return { status: "failed", message: "The session list is already updating." }
    if (previous?.archived === archived) {
      setState({ sessionListNotice: checkingArchive })
      void reconcileLifecycle(owner, sessionID)
      return { status: "unknown", message: checkingArchive }
    }
    if (!previous && archiveIntents.size >= 64) return { status: "failed", message: "Wait for pending Session changes to finish." }
    const prior = container.state.sessions.find(row => row.id === sessionID) ?? container.state.carouselSessions?.find(row => row.id === sessionID) ??
      (container.state.selectedSessionInfo?.id === sessionID ? container.state.selectedSessionInfo : undefined)
    const carousel = container.state.carouselSessions?.find(row => row.id === sessionID)
    const device = container.state.activeDeviceID
    const intent = { archived, removed, checking: false }
    const selected = removed && container.state.activeSessionID === sessionID
    const workspace = container.state.selectedWorkspaceID
    if (previous) clearArchiveIntent(sessionID)
    archiveIntents.set(sessionID, intent)
    const dispatched = owner.request(archived ? "session.archive" : "session.unarchive", { sessionID, ...(removed ? { input: { removed: true } } : {}), timeoutMs: 10_000 })
    if (archived) {
      const update = <T extends SessionInfoView>(row: T) => row.id === sessionID ? applySessionArchiveRow(row, true, removed) : row
      sessionPages = sessionPages.map(page => ({ ...page, rows: page.rows.map(update) }))
      batch(() => {
        setState({ sessions: container.state.sessions.map(update), carouselSessions: container.state.carouselSessions?.filter(row => row.id !== sessionID) })
        if (selected) leaveRemovedSession(sessionID)
      })
    }
    const closedAt = selectionToken
    const outcome = await dispatched
    if (isDeletedSession(owner, sessionID)) return { status: "failed", message: "This session has already been permanently deleted." }
    const current = archiveIntents.get(sessionID) === intent
    const connected = isCurrentConnection(owner)
    if (current && (!connected || outcome.status === "unknown")) {
      intent.checking = true
      if (container.state.activeDeviceID === device) {
        setState({ sessionListNotice: checkingArchive })
        if (transport) void reconcileLifecycle(transport, sessionID)
        if (connected) refreshLifecycle(owner)
      }
      return { status: "unknown", message: checkingArchive }
    }
    if (!connected) return { status: "unknown", message: "The connection changed. Check the original Session." }
    if (current) clearArchiveIntent(sessionID)
    if (outcome.status === "ok") {
      if (current) applySessionArchiveState(sessionID, archived, removed)
      refreshLifecycle(owner)
      return { status: "ok", message: "" }
    }
    if (current && previous && !removingSession(sessionID)) {
      archiveIntents.set(sessionID, previous)
      setState({ sessionListNotice: checkingArchive })
      void reconcileLifecycle(owner, sessionID)
    }
    if (current && archived && outcome.status !== "unknown" && !removingSession(sessionID)) {
      const restore = (row: SessionInfoView) => row.id === sessionID ? applySessionArchiveRow(row, prior?.archived ?? false, prior?.removed, prior?.removedAt) : row
      sessionPages = sessionPages.map(page => ({ ...page, rows: page.rows.map(restore) }))
      const closed = selected && closedAt === selectionToken && container.state.closedSessionID === sessionID && !container.state.activeSessionID
      setState({ sessions: container.state.sessions.map(restore),
        ...(closed ? { closedSessionID: undefined } : {}),
        ...(carousel ? { carouselSessions: sortSessions([...(container.state.carouselSessions ?? []), carousel]) } : {}) })
      if (closed && container.state.selectedWorkspaceID === workspace) void selectSession(sessionID, prior)
    }
    const failure = sessionActionFailure(outcome, archived ? removed ? "Remove session" : "Archive session" : "Restore session")
    if (current && archived) setState({ sessionListNotice: failure.message })
    return failure
  }

  const deleteOutcome = async (sessionID: string, commandID: string): Promise<RemoteRequestOutcome> => {
    const owner = transport
    if (!owner || container.state.transport.kind !== "open" || container.state.connection.kind === "offline") return { status: "unavailable", reason: "not-connected" }
    if (!isRemoteSessionActionAuthorized("remove")) return { status: "failed", error: { code: "unknown_operation", message: remoteSessionActionUnavailableReason("remove") ?? "Delete is unavailable." } }
    const existing = container.state.mutations.find(entry => entry.kind === "remove" && entry.sessionID === sessionID)
    if (existing?.state === "unknown") {
      void reconcileLifecycle(owner, sessionID, existing.id)
      return { status: "unknown", error: { code: "outcome_unknown", message: "Checking the original deletion. No new command was sent." } }
    }
    if (existing?.state === "sending" || hiddenSession(sessionID)) return { status: "failed", error: { code: "invalid_message", message: "This Session is already being deleted." } }
    if (removing.size >= 64) return { status: "failed", error: { code: "invalid_message", message: "Wait for pending deletions to finish." } }
    const id = commandID
    const family = removalFamily(sessionID)
    if (existing) dismissSend(existing.id)
    removing.set(sessionID, family)
    const state = container.state
    const page = { workspace: state.selectedWorkspaceID, filter: state.sessionFilter, query: state.sessionQuery }
    const keep = (row: SessionInfoView) => !family.has(row.id)
    const removedRows = state.sessions.filter(row => !keep(row))
    const removedCarousel = state.carouselSessions?.filter(row => !keep(row)) ?? []
    const active = state.activeSessionID
    const team = state.team
    const activity = state.familyActivity
    batch(() => {
      setState({
        hiddenSessionIDs: hiddenSessionIDs(),
        sessions: state.sessions.filter(keep),
        carouselSessions: state.carouselSessions?.filter(keep),
        advertised: state.advertised.filter(key => !family.has(key)),
        team: team && !family.has(team.rootID) ? { ...team, tasks: team.tasks.filter(task => !family.has(task.sessionID)),
          shells: team.shells.filter(shell => !family.has(shell.ownerID)), sideChats: team.sideChats.filter(chat => !family.has(chat.id)) } : undefined,
        teamCues: state.teamCues.filter(cue => !family.has(cue.childID)),
        familyActivity: activity && !family.has(activity.rootID) ? { ...activity,
          members: activity.members.filter(member => !family.has(member.sessionID)) } : undefined,
      })
      if (active && family.has(active)) leaveRemovedSession(active)
    })
    const closedAt = selectionToken
    if (!isCurrentConnection(owner) || removing.get(sessionID) !== family) {
      if (removing.get(sessionID) === family) {
        removing.delete(sessionID)
        setState({ hiddenSessionIDs: hiddenSessionIDs(), sessionListNotice: "The connection changed. Deletion was not sent." })
        if (transport) refreshLifecycle(transport)
      }
      return { status: "unavailable", reason: "not-connected" }
    }
    const result = await request({ id, kind: "remove", label: "Delete Session", state: "sending", sessionID, operation: "session.remove", input: { commandID: id } }, { sessionID, retain: true })
    if (isDeletedSession(owner, sessionID)) return { status: "ok", value: undefined }
    if (removing.get(sessionID) !== family) return { status: "unknown", error: { code: "outcome_unknown", message: "The original connection changed." } }
    if (!isCurrentConnection(owner)) {
      finishMutation(id, "unknown", "Deletion unconfirmed. Checking the original Session.")
      if (transport) void reconcileLifecycle(transport, sessionID, id)
      return { status: "unknown", error: { code: "outcome_unknown", message: "The connection changed. Deletion is unconfirmed." } }
    }
    if (result.status === "ok" || result.status === "failed" && result.error.code === "not_found") {
      retireRemovedSession(sessionID)
      refreshLifecycle(owner)
      return result.status === "ok" ? result : { status: "ok", value: undefined }
    }
    if (result.status === "unknown") {
      void reconcileLifecycle(owner, sessionID, id)
      return result
    }
    removing.delete(sessionID)
    const samePage = page.workspace === container.state.selectedWorkspaceID && page.filter === container.state.sessionFilter && page.query === container.state.sessionQuery
    const sessions = samePage ? sortSessions([...removedRows.filter(row => !hiddenSession(row.id)), ...container.state.sessions]) : container.state.sessions
    setState({ hiddenSessionIDs: hiddenSessionIDs(), sessions, advertised: sessions.map(row => row.id),
      carouselSessions: sortSessions([...removedCarousel.filter(row => !hiddenSession(row.id)), ...(container.state.carouselSessions ?? [])]),
      sessionListNotice: describeOutcome(result, "Delete Session") })
    if (samePage && active && family.has(active) && closedAt === selectionToken && container.state.closedSessionID === active && !container.state.activeSessionID)
      void selectSession(active, state.selectedSessionInfo?.id === active ? state.selectedSessionInfo : undefined)
    if (teamWatching && container.state.team) void loadTeam(owner, selectionToken, container.state.team.rootID, undefined, "all")
    return result
  }

  const sessionTarget = (sessionID: string): { readonly parentID?: string; readonly scope?: "bound" | "standalone"; readonly running?: boolean } => {
    const known = container.state.sessions.find((entry) => entry.id === sessionID)
      ?? (container.state.selectedSessionInfo?.id === sessionID ? container.state.selectedSessionInfo : undefined)
      ?? container.state.carouselSessions?.find((entry) => entry.id === sessionID)
    const teamChild = container.state.team?.tasks.some((task) => task.sessionID === sessionID && task.parentID !== undefined) === true
    const parentID = known?.parentID ?? (teamChild ? container.state.team?.rootID : undefined)
    const running = known?.running === true || container.state.sessionStatus?.running.has(sessionID) === true
    return {
      ...(parentID === undefined ? {} : { parentID }),
      ...(known?.scope === undefined ? {} : { scope: known.scope }),
      running,
    }
  }

  const renameSession = async (sessionID: string, title: string): Promise<TeamResult> => {
    if (!validSessionRenameTitle(title)) return { status: "failed", message: "Enter a non-empty Session title (up to 256 characters, no control characters)." }
    if (!isRemoteSessionActionAuthorized("rename")) return { status: "failed", message: remoteSessionActionUnavailableReason("rename") ?? "Rename is not authorized on this runtime." }
    const owner = transport
    if (!owner || container.state.transport.kind !== "open") return { status: "failed", message: "Connect to the device before changing the session list." }
    const blocked = remoteSessionActionEligibilityReason("rename", sessionTarget(sessionID))
    if (blocked !== undefined) return { status: "failed", message: blocked }
    const key = JSON.stringify([container.state.activeDeviceID, sessionID, "rename"])
    if (teamCommands.has(key)) return { status: "failed", message: "This Session is already being renamed." }
    const trimmed = title.trim()
    teamCommands.add(key)
    const outcome = await owner.request("session.rename", { sessionID, input: { title: trimmed }, timeoutMs: 10_000 }).finally(() => teamCommands.delete(key))
    if (!isCurrentConnection(owner)) return { status: "unknown", message: "The connection changed. Recheck the session list." }
    if (outcome.status !== "ok") return sessionActionFailure(outcome, "Rename session")
    const update = (row: SessionInfoView) => row.id === sessionID ? { ...row, title: trimmed } : row
    setState({
      sessions: container.state.sessions.map(update),
      selectedSessionInfo: container.state.selectedSessionInfo ? update(container.state.selectedSessionInfo) : undefined,
      view: container.state.view?.id === sessionID ? { ...container.state.view, title: trimmed } : container.state.view,
    })
    sessionsToken += 1
    void loadSessions(sessionsToken)
    return { status: "ok", message: "" }
  }

  const forkSession: RemoteStore["forkSession"] = async (sessionID, messageID) => {
    if (!validSessionForkMessageID(messageID)) return { status: "failed", message: "Choose a valid message ID to fork from." }
    if (!isRemoteSessionActionAuthorized("fork")) return { status: "failed", message: remoteSessionActionUnavailableReason("fork") ?? "Fork is not authorized on this runtime." }
    const owner = transport
    if (!owner || container.state.transport.kind !== "open") return { status: "failed", message: "Connect to the device before changing the session list." }
    const blocked = remoteSessionActionEligibilityReason("fork", sessionTarget(sessionID))
    if (blocked !== undefined) return { status: "failed", message: blocked }
    const key = JSON.stringify([container.state.activeDeviceID, sessionID, "fork"])
    if (teamCommands.has(key)) return { status: "failed", message: "This Session is already being forked." }
    teamCommands.add(key)
    const outcome = await owner.request("session.fork", {
      sessionID,
      ...(messageID === undefined ? {} : { input: { messageID } }),
      timeoutMs: 10_000,
    }).finally(() => teamCommands.delete(key))
    if (!isCurrentConnection(owner)) return { status: "unknown", message: "The connection changed. Recheck the session list." }
    if (outcome.status !== "ok") return sessionActionFailure(outcome, "Fork session")
    const data = typeof outcome.value === "object" && outcome.value !== null ? Reflect.get(outcome.value, "data") : undefined
    const forked = readSessionInfo(data)
    if (!forked || forked.id === sessionID || hiddenSession(forked.id)) return { status: "unknown", message: "Fork completed, but the new Session details could not be confirmed." }
    sessionsToken += 1
    void loadSessions(sessionsToken)
    return { status: "ok", sessionID: forked.id, message: `Forked to ${forked.title}.` }
  }

  const moveSession = async (sessionID: string, workspaceID: string): Promise<TeamResult> => {
    if (!validSessionRelocateWorkspaceID(workspaceID) || !container.state.sessionGroups.some((group) => group.id === workspaceID))
      return { status: "failed", message: "Choose an advertised workspace to move this Session." }
    if (!isRemoteSessionActionAuthorized("move")) return { status: "failed", message: remoteSessionActionUnavailableReason("move") ?? "Move is not authorized on this runtime." }
    const owner = transport
    if (!owner || container.state.transport.kind !== "open") return { status: "failed", message: "Connect to the device before changing the session list." }
    const blocked = remoteSessionActionEligibilityReason("move", sessionTarget(sessionID))
    if (blocked !== undefined) return { status: "failed", message: blocked }
    const key = JSON.stringify([container.state.activeDeviceID, sessionID, "relocate"])
    if (teamCommands.has(key)) return { status: "failed", message: "This Session is already being moved." }
    teamCommands.add(key)
    const outcome = await owner.request("session.relocate", { sessionID, input: { workspaceID }, timeoutMs: 10_000 }).finally(() => teamCommands.delete(key))
    if (!isCurrentConnection(owner)) return { status: "unknown", message: "The connection changed. Recheck the session list." }
    if (outcome.status !== "ok") return sessionActionFailure(outcome, "Move session")
    sessionsToken += 1
    void loadSessions(sessionsToken)
    return { status: "ok", message: "" }
  }

  const ownsSkills = (scope: SkillScope) => container.state.activeSessionID === scope.sessionID &&
    container.state.activeDeviceID === scope.deviceID && container.state.generation === scope.generation &&
    container.state.connection.kind === "connected"

  const api: RemoteStore = {
    container,
    latency,
    queryClient,
    link,
    selectionFence: () => selectionToken,
    startVoice: async (input) => {
      const owner = transport
      const selection = selectionToken
      const sessionlessPreview = input.preview === true && input.sessionID === "__preview__" && !input.check
      if (!owner || owner.status().kind !== "open" || container.state.connection.kind !== "connected" || (!sessionlessPreview && container.state.activeSessionID !== input.sessionID))
        throw new VoiceStartError("unavailable")
      const signal = sessionlessPreview
        ? input.signal
        : (input.signal ? AbortSignal.any([input.signal, selectionReads.signal]) : selectionReads.signal)
      signal?.throwIfAborted()
      const stream = await startVoice(owner, signal ? { ...input, signal } : input)
      if (isCurrentConnection(owner) && (sessionlessPreview || selection === selectionToken) && owner.status().kind === "open" && !signal?.aborted) return stream
      stream.stop()
      throw new VoiceStartError("unavailable")
    },
    state: () => container.state,
    subscribe: (listener) => {
      const subscription = container.subscribe(() => listener())
      subscriptions.add(subscription)
      return () => {
        subscriptions.delete(subscription)
        subscription.unsubscribe()
      }
    },
    readStoredLatency: async (before) => {
      const owner = transport
      const deviceID = container.state.activeDeviceID
      const generation = container.state.generation
      if (owner === undefined || deviceID === undefined || container.state.transport.kind !== "open") return { status: "unavailable" }
      const outcome = await owner.request("telemetry.list", before === undefined ? {} : { input: { before } })
      if (transport !== owner || container.state.activeDeviceID !== deviceID || container.state.generation !== generation) return { status: "unavailable" }
      if (outcome.status === "unavailable") return { status: "unavailable" }
      if (outcome.status === "unknown") return { status: "unknown" }
      if (outcome.status === "failed") return { status: outcome.error.code === "unknown_operation" ? "unsupported" : "failed" }
      const value = typeof outcome.value === "object" && outcome.value !== null ? Reflect.get(outcome.value, "data") : undefined
      if (typeof value !== "object" || value === null || Array.isArray(value)) return { status: "failed" }
      const data = Reflect.get(value, "data")
      const cursor = Reflect.get(value, "cursor")
      if (!Array.isArray(data) || data.length > RemoteLimits.maxLatencyPage || typeof cursor !== "object" || cursor === null || Array.isArray(cursor)) return { status: "failed" }
      const next = Reflect.get(cursor, "next")
      if (next !== undefined && (typeof next !== "string" || next.length < 1 || next.length > 256 || next === before)) return { status: "failed" }
      const rows = data.flatMap((entry: unknown) => {
        if (typeof entry !== "object" || entry === null || Array.isArray(entry) || Object.keys(entry).some((key) => key !== "receivedAt" && key !== "sample")) return []
        const receivedAt = Reflect.get(entry, "receivedAt")
        const sample = Reflect.get(entry, "sample")
        return typeof receivedAt === "number" && Number.isSafeInteger(receivedAt) && receivedAt >= 0 && isRemoteLatencySample(sample)
          ? [{ receivedAt, sample }] : []
      })
      if (rows.length !== data.length) return { status: "failed" }
      return { status: "ok", data: rows, ...(next === undefined ? {} : { next }) }
    },
    readTelemetryConsent: async () => {
      const owner = transport
      const deviceID = container.state.activeDeviceID
      const generation = container.state.generation
      if (owner === undefined || deviceID === undefined || container.state.transport.kind !== "open") return { status: "unavailable" }
      const outcome = await owner.request("telemetry.consent.get", { timeoutMs: 5_000 })
      if (transport !== owner || container.state.activeDeviceID !== deviceID || container.state.generation !== generation) return { status: "unavailable" }
      if (outcome.status !== "ok") {
        if (isAgentUnavailable(outcome)) {
          setState(markAgentOffline())
          return { status: "unavailable" }
        }
        const unsupported = outcome.status === "failed" && outcome.error.code === "unknown_operation"
        setState({ telemetryConsent: { status: unsupported ? "unsupported" : "failed", ...(unsupported ? {} : { error: "Could not read telemetry consent." }) } })
        return { status: unsupported ? "unsupported" : "failed" }
      }
      const value = outcome.value
      if (typeof value !== "object" || value === null || Array.isArray(value)) {
        setState({ telemetryConsent: { status: "failed", error: "The machine returned an invalid consent response." } })
        return { status: "failed" }
      }
      const data = Reflect.get(value, "data")
      if (!validTelemetryConsentState(data)) {
        setState({ telemetryConsent: { status: "failed", error: "The machine returned an invalid consent response." } })
        return { status: "failed" }
      }
      setState({ telemetryConsent: data.consent === undefined ? { status: "undecided" } : { status: data.consent.enabled ? "enabled" : "disabled", consent: data.consent } })
      if (data.consent?.enabled) {
        latencyUnsupported = false
        scheduleLatencyUpload()
      }
      else {
        cancelLatencyUpload?.()
        cancelLatencyUpload = undefined
        pendingLatency.length = 0
        if (latencyUpload === undefined) setState({ latencySync: "idle" })
      }
      return { status: "ok", state: data }
    },
    setTelemetryConsent: async (enabled) => {
      const owner = transport
      const deviceID = container.state.activeDeviceID
      const generation = container.state.generation
      const previousConsent = container.state.telemetryConsent
      if (owner === undefined || deviceID === undefined || container.state.transport.kind !== "open") return { status: "unavailable" }
      if (!enabled) {
        cancelLatencyUpload?.()
        cancelLatencyUpload = undefined
        pendingLatency.length = 0
        setState({ telemetryConsent: { ...previousConsent, status: "disabled", error: undefined }, latencySync: "idle" })
      }
      const outcome = await owner.request("telemetry.consent.set", { input: { enabled, noticeVersion: 1 }, timeoutMs: 10_000 })
      if (transport !== owner || container.state.activeDeviceID !== deviceID || container.state.generation !== generation) return { status: "unavailable" }
      if (outcome.status !== "ok") {
        setState({ telemetryConsent: { ...previousConsent, error: outcome.status === "unknown" ? "The decision was not confirmed; it was not resent." : "The decision could not be saved." } })
        return { status: outcome.status === "unknown" ? "unknown" : "failed" }
      }
      const value = outcome.value
      const data = typeof value === "object" && value !== null ? Reflect.get(value, "data") : undefined
      if (!validTelemetryConsent(data)) {
        setState({ telemetryConsent: { ...previousConsent, error: "The machine returned an invalid consent decision." } })
        return { status: "failed" }
      }
      setState({ telemetryConsent: { status: data.enabled ? "enabled" : "disabled", consent: data } })
      if (data.enabled) {
        latencyUnsupported = false
        scheduleLatencyUpload()
      }
      else {
        cancelLatencyUpload?.()
        cancelLatencyUpload = undefined
        pendingLatency.length = 0
        if (latencyUpload === undefined) setState({ latencySync: "idle" })
      }
      return { status: "ok", consent: data }
    },
    signInURL: (provider, redirectAfter = "/remote/") => signInURL(provider, redirectAfter),
    load: async () => {
      if (signingOut) return
      stopAwaitingMachine()
      const token = ++accountToken
      if (aliasWrite !== undefined) await aliasWrite
      if (token !== accountToken) return
      const startedAt = monotonicNow()
      const me = await options.http.me()
      // A read that settles after sign-out, a rejected credential, a deliberate
      // disconnect, or a newer read describes an account this store no longer shows.
      if (token !== accountToken) {
        if (aliasAccountToken === accountToken) return api.load()
        return
      }
      const elapsed = Math.max(0, Math.round(monotonicNow() - startedAt))
      latency.recordRequest({ operation: "account.read", outcome: me.ok ? "ok" : "failed", queueMs: 0, settlementMs: elapsed, totalMs: elapsed })
      if (!me.ok) {
        if (me.status === 401 || me.status === 403) {
          // The account answer is authoritative: the browser session is gone, so the
          // connection that session authorized ends with it. The signed-out state is
          // published before the teardown, so no device-carrying state paints.
          setState({
            connection: { kind: "signed-out" },
            owner: undefined,
            devices: [],
            advertised: [],
            sessions: [],
            activeSessionID: undefined,
            view: undefined,
          })
          api.disconnect()
          return
        }
        if (me.kind === "unexpected-body") {
          // A static deployment answers API paths with the application document.
          setState({
            connection: { kind: "unavailable", reason: "not-configured" },
            owner: undefined,
            devices: [],
            sessions: [],
            advertised: [],
            activeSessionID: undefined,
            view: undefined,
          })
          return
        }
        // A failed refresh keeps the connection the workspace already resolved and
        // reports the failure. Only an account with no answer yet takes the failure as
        // its own state, so a read that really failed is never hidden behind the
        // pending state.
        setState(
          container.state.connection.kind === "loading"
            ? { connection: { kind: "error", message: me.message }, notice: me.message }
            : { notice: me.message },
        )
        awaitMachine()
        return
      }
      if (container.state.owner && container.state.owner.id !== me.value.user.id) api.disconnect()
      const adoptionToken = accountToken
      const devices = me.value.devices
      const chosen = container.state.activeDeviceID ?? readRememberedMachine(storage)
      const selected = devices.find((device) => device.id === chosen)
      if (selected?.status === "active" && !selected.online) {
        setState({ owner: { id: me.value.user.id, expiresAt: me.value.session.expiresAt }, devices })
        const answering = transport !== undefined && answeredBy === transport && transport.status().kind === "open" &&
          offlineEpisode === undefined && offlineDeviceID !== selected.id
        if (answering) return
        const alreadyOffline = offlineDeviceID === selected.id || container.state.connection.kind === "offline"
        const episode = offlineEpisode?.deviceID === selected.id ? offlineEpisode : { deviceID: selected.id, at: now(), attempts: 0 }
        holdMachineOffline(selected.id, displayDeviceName(selected), alreadyOffline)
        offlineEpisode = episode
        watchOfflineWakeups()
        scheduleOfflineProbe()
        return
      }
      const activeDevices = devices.filter((device) => device.status === "active" && device.online)
      const first = activeDevices[0]
      const stillPresent = activeDevices.some((device) => device.id === container.state.activeDeviceID)
      const remembered = activeDevices.find((device) => device.id === chosen)
      const lost = chosen !== undefined && remembered === undefined
      const adopted = stillPresent ? undefined : chosen === undefined ? (activeDevices.length === 1 ? first : undefined) : remembered
      const generation = container.state.generation
      setState({
        owner: { id: me.value.user.id, expiresAt: me.value.session.expiresAt },
        devices,
        connection: stillPresent
          ? selected !== undefined && selected.alias !== undefined && container.state.connection.kind === "connected"
            ? { kind: "connected", deviceName: displayDeviceName(selected) }
            : container.state.connection
          : adopted
            ? { kind: "connecting" }
            : deviceConnection(devices.filter((device) => device.status === "active").length),
      })
      if (generation !== container.state.generation || adoptionToken !== accountToken) return
      if (adopted !== undefined) api.connect(adopted.id)
      else if (stillPresent && offlineEpisode?.deviceID === selected?.id) wakeOfflineMachine()
      else if (!stillPresent && container.state.activeDeviceID !== undefined) api.disconnect()
      if (lost) {
        writeRememberedMachine(storage, chosen)
        setState({ notice: chosenMachineGone })
      }
      awaitMachine()
    },
    logout: () => {
      if (signingOut) return signingOut
      signingOut = Promise.resolve().then(() => options.http.logout()).then(result => {
        if (!result.ok) {
          const message = "Sign-out was not confirmed. Check this browser’s account before trying again."
          setState({ connection: { kind: "error", message }, notice: message })
          return { ...result, message }
        }
        setState({ connection: { kind: "signed-out" }, notice: "Signed out." })
        return result
      }).finally(() => { signingOut = undefined })
      stopAwaitingMachine()
      sends.forEach(progress => progress.cancelRetry?.())
      sends.clear()
      writeRememberedMachine(storage, "")
      clearCatalogs()
      disconnectDevice(false, {
        owner: undefined, devices: [], mutations: [], mutationToasts: [],
        connection: { kind: "loading" }, notice: undefined,
      })
      latency.clearTrace()
      return signingOut
    },
    setDeviceAlias: async (deviceID, alias) => {
      const owner = container.state.owner
      if (owner === undefined) return { ok: false, status: 401, kind: "http", message: "Sign in before changing a machine name" }
      if (aliasWrite !== undefined) return { ok: false, status: 409, kind: "http", message: "A machine name is already being saved" }
      const token = accountToken
      const pending = options.http.setDeviceAlias(deviceID, alias)
      aliasWrite = pending
      const result = await pending
      aliasWrite = undefined
      if (!result.ok || token !== accountToken || container.state.owner?.id !== owner.id) return result
      accountToken += 1
      aliasAccountToken = accountToken
      const device = container.state.devices.find((entry) => entry.id === result.value.deviceID)
      const connection = container.state.connection
      setState({ devices: container.state.devices.map((entry) => entry.id === result.value.deviceID ? { ...entry, alias: result.value.alias } : entry),
        ...(device !== undefined && container.state.activeDeviceID === device.id && (connection.kind === "connected" || connection.kind === "offline")
          ? { connection: { ...connection, deviceName: result.value.alias ?? device.name } } : {}),
      })
      return result
    },
    enrollments: () => options.http.enrollments(),
    createEnrollment: (replaces) => options.http.createEnrollment(replaces),
    revokeEnrollment: (enrollmentID) => options.http.revokeEnrollment(enrollmentID),
    revokeDevice: async (deviceID) => {
      const result = await options.http.revokeDevice(deviceID)
      if (result.ok) {
        await api.load()
      }
      return result
    },
    connect: (deviceID) => {
      if (signingOut) return
      stopAwaitingMachine()
      machineReads = 0
      selectionReads.abort()
      selectionReads = new AbortController()
      cancelSnapshotWork()
      writeRememberedMachine(storage, deviceID)
      goalsInFlight.clear()
      submittedGoals.clear()
      capturedUnsupported = false
      resetCapturedRefresh()
      resetTaskCosts()
      resetSessionUsage()
      cancelSessionsFrameWindow?.()
      cancelSessionsFrameWindow = undefined
      sessionsFrameQueued = false
      const switching = container.state.activeDeviceID !== deviceID
      if (switching && container.state.activeDeviceID !== undefined) {
        clearPendingLatency()
        latency.clear()
        latency.clearTrace()
      } else {
        cancelLatencyUpload?.()
        cancelLatencyUpload = undefined
        latencyUpload = undefined
        latencyUnsupported = false
      }
      if (switching) {
        offlineDeviceID = undefined
        endOfflineEpisode()
      }
      clearImageSources()
      stopTeamReads()
      const sameDevice = container.state.activeDeviceID === deviceID
      const drafts = sameDevice ? container.state.drafts : {}
      const queuedPromptDrafts = sameDevice ? container.state.queuedPromptDrafts : {}
      const promptDraftFocus = sameDevice ? container.state.promptDraftFocus : undefined
      const creation = container.state.sessionCreation?.deviceID === deviceID ? container.state.sessionCreation : undefined
      const previous = transport
      clearSubscriptionResubscribe()
      resetSubscriptionLossRetries(previous)
      transport = undefined
      lastStatusKind = "idle"
      connectionOpened = false
      previous?.close(1000, "switching device")
      cancelSearch?.()
      cancelOpenRootReconcile()
      if (!sameDevice) {
        sessionPages = []
        openRootInfo = undefined
        activeListArchiveEpochs.clear()
        sessionArchiveEdits.clear()
      }
      cancelStatusReload?.()
      cancelStatusReload = undefined
      statusReadOwner = undefined
      statusReadPending = false
      statusBaseline = false
      statusReloading = false
      statusReloadLocal = false
      carouselRefreshPending = false
      carouselRevision += 1
      lastStatusReload = -Infinity
      lastCarouselReload = -Infinity
      // The new socket starts with no subscriptions, no alerts, and no list of its own.
      subscribedSessionID = undefined
      discardBatch()
      sessionsToken += 1
      const retainedTeam = sameDevice && container.state.team !== undefined
        ? { ...container.state.team, pageLoading: false, refreshing: false, sideChatLoading: false, economicsUnsupported: false, accountingUnsupported: false }
        : undefined
      batch(() => {
        if (sameDevice) invalidateCatalogReads()
        if (!sameDevice) clearCatalogs()
        endScope({
          activeDeviceID: deviceID,
          transport: { kind: "idle" },
          telemetryConsent: sameDevice ? container.state.telemetryConsent : { status: "loading" },
          sessions: sameDevice ? container.state.sessions : [],
          carouselSessions: sameDevice ? container.state.carouselSessions : [],
          carouselStatus: sameDevice ? container.state.carouselStatus : "loading",
          sessionStatus: sameDevice ? container.state.sessionStatus : undefined,
          advertised: sameDevice ? container.state.advertised : [],
          activeSessionID: sameDevice ? container.state.activeSessionID : undefined,
          sessionUsage: sameDevice ? container.state.sessionUsage : undefined,
          view: sameDevice ? container.state.view : undefined,
          live: sameDevice ? container.state.live : undefined,
          history: sameDevice ? container.state.history : undefined,
          notice: undefined,
          drafts,
          queuedPromptDrafts,
          promptDraftFocus,
          confirmedModelSwitches: sameDevice ? container.state.confirmedModelSwitches : {},
          mutations: container.state.mutations.filter((mutation) => !isGoalSetting(mutation)),
          mutationToasts: [],
          lastRelayDrop: sameDevice ? container.state.lastRelayDrop : undefined,
          team: retainedTeam,
          familyActivity: sameDevice ? container.state.familyActivity : undefined,
          teamCues: [],
          todos: sameDevice ? container.state.todos : undefined,
          sessionGroups: sameDevice ? container.state.sessionGroups : [],
          selectedWorkspaceID: sameDevice ? container.state.selectedWorkspaceID : undefined,
          selectedSessionInfo: sameDevice ? container.state.selectedSessionInfo : undefined,
          sessionQuery: sameDevice ? container.state.sessionQuery : "",
          sessionFilter: sameDevice ? container.state.sessionFilter : "all",
          sessionListStatus: sameDevice ? container.state.sessionListStatus : "idle",
          sessionListNotice: undefined,
          sessionRowsStale: false,
          sessionPageLoading: false,
          sessionPaginationLoading: false,
          sessionHasNext: false,
          sessionHasPrevious: false,
          sessionCreation: creation?.status === "creating" ? { ...creation, status: "unknown", message: "The connection changed before creation settled. Check or retry this session explicitly." } : creation,
        })
        endAlerts(offlineEpisode?.deviceID === deviceID, switching)
      })
      const created = options.createTransport(deviceID, {
        onRequestTiming: (sample) => {
          if (isCurrentConnection(created) && sample.outcome === "ok" && !sample.operation.startsWith("notice.") && !sample.operation.startsWith("telemetry."))
            recordAgentAnswer(created)
          if (isCurrentConnection(created) && sample.operation !== "telemetry.consent.get" && sample.operation !== "telemetry.consent.set" &&
            sample.operation !== "telemetry.append" && sample.operation !== "telemetry.list") latency.recordRequest(sample)
          latency.recordTrace(sample)
        },
        onConnection: (diagnostic) => latency.recordConnection(diagnostic),
        onStatus: (status) => handleStatus(created, status),
        onSessionStatus: (status) => applyStatusFrame(created, status),
        onSubscriptionLost: (sessionID, id, detail) => {
          const owned = ownedSubscriptions.get(created)
          if (!owned || !isCurrentConnection(created) || container.state.activeSessionID !== sessionID) return
          const token = selectionToken
          const tooFarBehind = detail?.code === MOQ_PUBLISH_DONE_TOO_FAR_BEHIND
          const stillActive = () =>
            isCurrentConnection(created) &&
            selectionToken === token &&
            container.state.activeSessionID === sessionID &&
            ownedSubscriptions.get(created) === owned
          const deferUntilVisible = (onVisible: () => void) => {
            const page = pageDocument()
            if (!page || !page.hidden) {
              onVisible()
              return
            }
            clearSubscriptionResubscribe()
            setState({ notice: "Live updates fell behind. Catching up when this tab is visible." })
            const listener = () => {
              if (page.hidden) return
              clearSubscriptionResubscribe()
              if (!stillActive()) return
              onVisible()
            }
            page.addEventListener("visibilitychange", listener)
            cancelSubscriptionResubscribe = () => {
              page.removeEventListener("visibilitychange", listener)
            }
          }
          const runTooFarBehind = (delayMs: number) => {
            const launch = () => {
              if (!stillActive()) return
              const page = pageDocument()
              if (page?.hidden) {
                deferUntilVisible(() => runTooFarBehind(0))
                return
              }
              setState({ notice: "Live updates fell behind. Catching up with this session." })
              void recoverLive(created, "catch-up")
            }
            if (delayMs <= 0) {
              launch()
              return
            }
            clearSubscriptionResubscribe()
            setState({ notice: "Live updates fell behind. Catching up with this session." })
            const cancelTimer = schedule(() => {
              cancelSubscriptionResubscribe = undefined
              launch()
            }, delayMs)
            cancelSubscriptionResubscribe = cancelTimer
          }
          const resume = () => {
            if (!stillActive() || owned.get(sessionID) !== id) return
            owned.delete(sessionID)
            foregroundStream = undefined
            subscribedSessionID = undefined
            resetSessionUsage()
            cancelSnapshotWork()
            syncInteraction()
            flush()
            clearSubscriptionResubscribe()
            const attempt = nextSubscriptionLossAttempt(created, sessionID)
            if (tooFarBehind) {
              const delayMs = tooFarBehindBackoffMs(attempt)
              deferUntilVisible(() => runTooFarBehind(delayMs))
              return
            }
            const cause: LiveCause = {
              stage: "live-track",
              code: detail?.code === undefined ? "stream_end" : publishDoneNames[detail.code] ?? String(detail.code),
              message: detail?.reason || "The live stream ended",
            }
            if (detail?.code === MOQ_PUBLISH_DONE_INTERNAL_ERROR && detail.reason === "event exceeds transfer bound") {
              headValidator = undefined
              setState({ notice: "A live event exceeded the transfer limit. Refreshing from a session snapshot.",
                live: liveOf(sessionID, "recovering", cause) })
              void recoverLive(created, "transfer-limit")
              return
            }
            setState({ notice: `Live updates were interrupted: ${liveCauseText(cause)}. Resuming this session. Some streamed text may be missing.`,
              live: liveOf(sessionID, "recovering", cause) })
            void recoverLive(created, "interrupted")
          }
          // A co-delivered admission can still be settling through the async request API.
          if (owned.get(sessionID) === id) {
            resume()
            return
          }
          clearSubscriptionResubscribe()
          cancelSubscriptionResubscribe = schedule(() => {
            cancelSubscriptionResubscribe = undefined
            resume()
          }, 0)
        },
        onResync: (sessionID, messageID) => {
          if (!isCurrentConnection(created) || container.state.activeSessionID !== sessionID) return
          headValidator = undefined
          const token = selectionToken
          const refreshed = resyncSelected()
          if (messageID === undefined || !/^msg_[A-Za-z0-9_-]{1,124}$/.test(messageID)) return
          void refreshed.then(() => {
            const view = container.state.view
            if (token !== selectionToken || !isCurrentConnection(created) || created.status().kind !== "open" || view?.id !== sessionID) return
            const previous = view.messages.find((message) => message.id === messageID)
            if (previous?.kind === "assistant" && previous.shortened) return
            const marker: RemoteMessageView = { kind: "oversized", id: messageID, projected: previous?.kind === "oversized" ? previous.projected : previous !== undefined && (previous.kind !== "user" || previous.state !== "pending"), state: "loading" }
            setState({ view: { ...view, messages: previous
              ? view.messages.map((message) => message.id === messageID ? marker : message)
              : [...view.messages, marker] } })
            void loadOversizedMessage(messageID)
          })
        },
        onNotices: (frame) => applyNotices(created, frame, deviceID),
        onIndexNotices: (notices) => {
          if (!isCurrentConnection(created)) return
          let needsInventoryRefresh = false
          for (const notice of notices) {
            if (typeof notice !== "object" || notice === null) continue
            if (Reflect.get(notice, "kind") !== "INDEX_NOTICE_SESSION_LIFECYCLE") continue
            const sessionID = Reflect.get(notice, "session_id")
            if (typeof sessionID !== "string" || sessionID.length === 0) continue
            const eventType = Reflect.get(notice, "event_type")
            const state = Reflect.get(notice, "state")
            if (eventType === "session.deleted.2" || eventType === "session.deleted" || state === "INDEX_SESSION_STATE_DELETED") {
              retireRemovedSession(sessionID)
              continue
            }
            const archived = eventType === "session.archived.2" || eventType === "session.archived"
            const restored = eventType === "session.unarchived.2" || eventType === "session.unarchived"
            if (!(archived || restored) || hiddenSession(sessionID) || !acceptLifecycle(sessionID, Reflect.get(notice, "durable_seq"))) continue
            applySessionArchiveState(sessionID, archived, restored ? false : undefined)
            if (archived || !container.state.sessions.some(row => row.id === sessionID)) needsInventoryRefresh = true
          }
          if (needsInventoryRefresh) applySessionsFrame(created)
          const active = container.state.activeSessionID
          if (active !== undefined && notices.some((notice) => typeof notice === "object" && notice !== null &&
            Reflect.get(notice, "kind") === "INDEX_NOTICE_ATTENTION" && Reflect.get(notice, "root_session_id") === active &&
            Reflect.get(notice, "session_id") !== active)) {
            familyNotices++
            void loadFamilyRequests(created, active, selectionToken)
          }
          const team = container.state.team
          if (teamWatching && team !== undefined && team.shellStatus !== "unsupported" && selectionReadyToken === selectionToken &&
            notices.some((notice) => shellNoticeMatchesFamily(notice, active, team))) {
            void loadTeamShells(created, selectionToken, team.rootID)
          }
          if (teamWatching && team !== undefined && team.status !== "unsupported" && selectionReadyToken === selectionToken &&
            notices.some((notice) => taskNoticeMatchesFamily(notice, team))) {
            void loadTeam(created, selectionToken, team.rootID, undefined, "all")
          }
          if (!notices.some((notice) => {
            if (typeof notice !== "object" || notice === null) return false
            const kind = Reflect.get(notice, "kind")
            return kind === "INDEX_NOTICE_USAGE_UPDATED" || kind === "INDEX_NOTICE_QUOTA_PACE"
          })) return
          setState({ inventoryRevision: (container.state.inventoryRevision ?? 0) + 1 })
          for (const waiter of recoveryWaiters) if (waiter.dashboard) waiter.settle(true)
          invalidateUsage()
          if (active !== undefined && notices.some((notice) => {
            if (typeof notice !== "object" || notice === null) return false
            if (Reflect.get(notice, "kind") !== "INDEX_NOTICE_USAGE_UPDATED") return false
            const session = Reflect.get(notice, "session_id")
            return typeof session !== "string" || session.length === 0 || session === active
          })) {
            readSessionUsageTotal(created, active, selectionToken)
          }
        },
        onSessions: () => {
          if (!isCurrentConnection(created)) return
          applySessionsFrame(created)
          resumeLive(created, "inventory")
        },
        onIndexResumed: () => {
          const active = container.state.activeSessionID
          if (active !== undefined && isCurrentConnection(created)) void loadFamilyRequests(created, active, selectionToken)
        },
        onEvents: (sessionID, events) => {
          if (!isCurrentConnection(created)) return
          if (events.length > 0) resetSubscriptionLossRetries(created, sessionID)
          let projectChanged = events.some(changesProjectInbox)
          const swarmScope = currentScope()
          if (swarmScope) recordSwarmEvents(queryClient, swarmScope, events)
          for (const event of events) {
            if (typeof event === "object" && event !== null && Reflect.get(event, "type") === "coordination.updated") {
              projectChanged = true
              const scope = currentScope()
              const groupID = boardUpdateGroup(event, sessionID)
              if (scope && sessionID === container.state.activeSessionID && groupID !== undefined) {
                void queryClient.invalidateQueries({ queryKey: remoteKeys.swarmBoard(scope, sessionID, groupID), exact: true })
              }
              continue
            }
            if (typeof event === "object" && event !== null && Reflect.get(event, "type") === "session.interaction.changed") {
              const generation = interactionEventGeneration(event, sessionID)
              if (sessionID === container.state.activeSessionID && generation !== undefined) interaction.change(generation)
              continue
            }
            const createdAt = typeof event === "object" && event !== null ? Reflect.get(event, "created") : undefined
            if (typeof createdAt === "number" && Number.isFinite(createdAt)) latency.recordClient("stream.delay", now() - createdAt)
            queueEvent(sessionID, event)
          }
          if (projectChanged) invalidateCoordination(created)
        },
        onReconnect: () => {
          if (!isCurrentConnection(created)) return
          void reloadAfterReconnect(created)
        },
      }, {
        revision: () => ({ deviceID: container.state.activeDeviceID, generation: container.state.generation, sessionID: container.state.activeSessionID }),
        admit: (request) => {
          const issued = request.issuedRevision as { readonly deviceID?: string; readonly generation: number; readonly sessionID?: string }
          return isCurrentConnection(created) && created.status().kind === "open" && container.state.activeDeviceID === issued.deviceID &&
            container.state.generation === issued.generation && container.state.activeSessionID === issued.sessionID
        },
      })
      transport = created
      created.connect()
    },
    disconnect: () => {
      writeRememberedMachine(storage, "")
      disconnectDevice()
    },
    selectSession,
    leaveRemovedSession: (id) => {
      if (container.state.selectedSessionInfo?.id === id && container.state.selectedSessionInfo.removed) leaveRemovedSession(id)
    },
    watchInteraction: (enabled) => {
      if (interactionWatching === enabled) return
      interactionWatching = enabled
      syncInteraction()
    },
    revealInteraction: interaction.reveal,
    refreshInteraction: interaction.refresh,
    stopInteraction: interaction.stop,
    resumeInteraction: interaction.resume,
    steerInteraction: interaction.steer,
    pauseInteraction: interaction.pause,
    stopInteractionAction: interaction.stopAction,
    watchTeam: (enabled) => {
      if (teamWatching === enabled) return
      teamWatching = enabled
      if (!enabled) {
        stopTeamReads()
        activityWatching = false
        pageDocument()?.removeEventListener("visibilitychange", officeVisibility)
        setState({ team: undefined, familyActivity: undefined, teamCues: [] })
        return
      }
      const sessionID = container.state.activeSessionID
      if (sessionID === undefined) return
      const rootID = container.state.selectedSessionInfo?.parentID ?? sessionID
      setState({ team: emptyTeam(rootID, selectionFailedToken === selectionToken ? "error" : "loading"), teamCues: [] })
      if (selectionReadyToken === selectionToken && transport !== undefined) {
        void loadTeam(transport, selectionToken, rootID)
      }
    },
    watchFamilyActivity: (enabled) => {
      if (activityWatching === enabled) return
      activityWatching = enabled
      stopFamilyActivity()
      const page = pageDocument()
      page?.removeEventListener("visibilitychange", officeVisibility)
      if (enabled) page?.addEventListener("visibilitychange", officeVisibility)
      if (!enabled) {
        setState({ familyActivity: undefined })
        return
      }
      const rootID = container.state.team?.rootID
      if (rootID !== undefined) {
        setState({ familyActivity: { rootID, status: "loading", members: [] } })
        if (transport !== undefined) void loadFamilyActivity(transport, rootID)
      }
    },
    loadMoreTeam: async () => {
      const owner = transport
      const team = container.state.team
      if (!teamWatching || owner === undefined || team?.status !== "ready" || team.next === undefined || team.pageLoading || container.state.transport.kind !== "open") return
      await loadTeam(owner, selectionToken, team.rootID, team.next)
    },
    loadTeamControls: async (refresh = false) => {
      const owner = transport
      const team = container.state.team
      if (!teamWatching || owner === undefined || team?.status !== "ready" || container.state.transport.kind !== "open") return
      const token = selectionToken
      if (refresh === "shells") {
        if (team.shellStatus !== "unsupported") await loadTeamShells(owner, token, team.rootID, false)
        return
      }
      await Promise.all([
        ...(team.shellStatus === "loading" || team.shellStatus === "error" || refresh && team.shellStatus === "ready" ? [loadTeamShells(owner, token, team.rootID, refresh)] : []),
        ...(team.sideChatStatus === "loading" ? [loadSideChats(owner, token, team.rootID)] : []),
        ...(!team.economicsUnsupported && team.tasks.some((task) => task.tokens === undefined) ? [loadTeamEconomics(owner, token, team.rootID,
          team.tasks.filter((task) => task.tokens === undefined).slice(0, 15).map((task) => task.sessionID), "diagnostics")] : []),
      ])
    },
    loadSelectedSubagentEconomics: async () => {
      const owner = transport
      const team = container.state.team
      const childID = container.state.selectedSessionInfo?.id
      if (!teamWatching || owner === undefined || team?.status !== "ready" || container.state.selectedSessionInfo?.parentID !== team.rootID ||
        !team.tasks.some((task) => task.sessionID === childID) || childID === undefined || team.economicsUnsupported) return
      const token = selectionToken
      if (selectedEconomicsRead?.owner === owner && selectedEconomicsRead.token === token && selectedEconomicsRead.rootID === team.rootID && selectedEconomicsRead.childID === childID) return
      selectedEconomicsRead = { owner, token, rootID: team.rootID, childID }
      await loadTeamEconomics(owner, token, team.rootID, [childID], "both")
    },
    loadMoreSideChats: async () => {
      const owner = transport
      const team = container.state.team
      if (!teamWatching || owner === undefined || team?.sideChatStatus !== "ready" || team.sideChatNext === undefined || team.sideChatLoading || container.state.transport.kind !== "open") return
      setState({ team: { ...team, sideChatLoading: true } })
      await loadSideChats(owner, selectionToken, team.rootID, team.sideChatNext)
    },
    cancelSubagent: async (childID) => {
      const owner = transport
      const team = container.state.team
      if (!teamWatching || owner === undefined || team?.status !== "ready" || !team.tasks.some((task) => task.sessionID === childID && ["starting", "running", "waiting", "supervising"].includes(task.state)))
        return { status: "failed", message: "Subagent is not available for cancellation." }
      const rootID = team.rootID
      const token = selectionToken
      const outcome = await owner.request("session.subagent.cancel", { sessionID: rootID, input: { childID }, timeoutMs: 10_000 })
      if (token !== selectionToken || !isCurrentConnection(owner) || container.state.team?.rootID !== rootID) return { status: "unknown", message: "The family changed; check this subagent before retrying." }
      if (outcome.status !== "ok") return teamActionFailure(outcome, "Cancel subagent")
      const data = typeof outcome.value === "object" && outcome.value !== null ? Reflect.get(outcome.value, "data") : undefined
      const task = readTeamTask(data)
      if (task?.parentID !== rootID || task.sessionID !== childID) return { status: "unknown", message: "The device returned an unreadable cancellation; check the subagent before retrying." }
      applyTeamReply(container.state.team, task)
      return { status: "ok", message: "" }
    },
    answerSubagent: async (childID, questionID, text) => {
      const owner = transport
      const team = container.state.team
      if (!teamWatching || owner === undefined || team?.status !== "ready" || !team.tasks.some((task) => task.sessionID === childID && task.state === "waiting" && task.question?.id === questionID && task.question.deferred !== true))
        return { status: "failed", message: "This subagent question is no longer pending." }
      if (childQuestionBlocked(container.state.view, container.state.activeSessionID))
        return { status: "failed", message: "Resolve the current Session’s pending requests before answering a subagent." }
      const rootID = team.rootID
      const token = selectionToken
      const answerKey = `${rootID}:${childID}:${questionID}`
      if (childAnswers.has(answerKey)) return { status: "failed", message: "An answer to this subagent question is already being sent." }
      childAnswers.add(answerKey)
      const outcome = await owner.request("session.subagent.answer", { sessionID: rootID, input: { childID, questionID, text }, timeoutMs: 10_000 }).finally(() => childAnswers.delete(answerKey))
      if (token !== selectionToken || !isCurrentConnection(owner) || container.state.team?.rootID !== rootID) return { status: "unknown", message: "The family changed; check the question before retrying." }
      if (outcome.status !== "ok") return teamActionFailure(outcome, "Answer subagent")
      const data = typeof outcome.value === "object" && outcome.value !== null ? Reflect.get(outcome.value, "data") : undefined
      const task = readTeamTask(data)
      if (task?.parentID !== rootID || task.sessionID !== childID) return { status: "unknown", message: "The device returned an unreadable answer; check the subagent before retrying." }
      applyTeamReply(container.state.team, task)
      return { status: "ok", message: "" }
    },
    pinSession: async (sessionID, pinned) => {
      const owner = transport
      if (!owner || container.state.transport.kind !== "open" || !container.state.sessions.some((session) => session.id === sessionID))
        return { status: "failed", message: "Session is not available for pinning." }
      const outcome = await owner.request(pinned ? "session.pin" : "session.unpin", { sessionID, timeoutMs: 10_000 })
      if (!isCurrentConnection(owner)) return { status: "unknown", message: "The connection changed; check the Session before retrying." }
      if (outcome.status !== "ok") return teamActionFailure(outcome, pinned ? "Pin Session" : "Unpin Session")
      const pinnedAt = pinned ? Date.now() : undefined
      const update = (session: SessionInfoView) => session.id === sessionID ? { ...session, pinnedAt } : session
      setState({ sessions: container.state.sessions.map(update), selectedSessionInfo: container.state.selectedSessionInfo ? update(container.state.selectedSessionInfo) : undefined })
      sessionsToken += 1
      void loadSessions(sessionsToken)
      return { status: "ok", message: "" }
    },
    deleteSession: async (sessionID) => {
      const outcome = await deleteOutcome(sessionID, crypto.randomUUID())
      return outcome.status === "ok" ? { status: "ok", message: "" } : sessionActionFailure(outcome, "Delete Session")
    },
    pinSubagent: async (childID, pinned) => {
      const owner = transport
      const team = container.state.team
      if (!teamWatching || owner === undefined || team?.status !== "ready" || !team.tasks.some((task) => task.sessionID === childID))
        return { status: "failed", message: "Subagent is not available for pinning." }
      const rootID = team.rootID
      const token = selectionToken
      const outcome = await owner.request(pinned ? "session.pin" : "session.unpin", { sessionID: childID, timeoutMs: 10_000 })
      if (token !== selectionToken || !isCurrentConnection(owner) || container.state.team?.rootID !== rootID)
        return { status: "unknown", message: "The family changed; check this subagent before retrying." }
      if (outcome.status !== "ok") return teamActionFailure(outcome, pinned ? "Pin subagent" : "Unpin subagent")
      await loadTeam(owner, token, rootID, undefined, "all")
      const refreshed = container.state.team?.tasks.find((item) => item.sessionID === childID)
      if (!refreshed || pinned && refreshed.pinnedAt === undefined || !pinned && refreshed.pinnedAt !== undefined)
        return { status: "unknown", message: "Pin state could not be refreshed; check the task before retrying." }
      return { status: "ok", message: "" }
    },
    continueRecovery: async (childID) => {
      const owner = transport
      const team = container.state.team
      const itemID = team?.tasks.find((task) => task.sessionID === childID)?.stoppedRecovery?.itemID
      if (!teamWatching || owner === undefined || team?.status !== "ready" || itemID === undefined)
        return { status: "failed", message: "This subagent has no stopped recovery to continue." }
      const rootID = team.rootID
      const token = selectionToken
      const key = `${rootID}:${itemID}`
      if (recoveryContinues.has(key)) return { status: "failed", message: "A Continue for this subagent is already being sent." }
      recoveryContinues.add(key)
      const outcome = await owner.request("session.review.decide", { sessionID: childID, input: { itemID, decision: { kind: "recovery", choice: "continue" } }, timeoutMs: 10_000 }).finally(() => recoveryContinues.delete(key))
      if (token !== selectionToken || !isCurrentConnection(owner) || container.state.team?.rootID !== rootID)
        return { status: "unknown", message: "The family changed; check this subagent before retrying." }
      await loadTeam(owner, token, rootID, undefined, "all")
      if (container.state.activeSessionID !== undefined) await loadReview(owner, container.state.activeSessionID, token)
      if (outcome.status !== "ok") {
        return teamActionFailure(outcome, "Continue subagent")
      }
      if (container.state.team?.tasks.find((task) => task.sessionID === childID)?.stoppedRecovery?.itemID === itemID)
        return { status: "unknown", message: "The Continue could not be confirmed; check the subagent before retrying." }
      return { status: "ok", message: "" }
    },
    readSessionSkills: async (scope, signal) => {
      const owner = transport
      if (!owner || !ownsSkills(scope)) throw new Error("Reconnect to the selected Session to inspect skills.")
      const outcome = await owner.request("session.skills", { sessionID: scope.sessionID, signal: AbortSignal.any([signal, selectionReads.signal]) })
      if (!isCurrentConnection(owner) || !ownsSkills(scope)) throw new Error("The selected Session changed.")
      if (outcome.status !== "ok") throw new Error(describeOutcome(outcome, "Read Session skills"))
      const skills = readSessionSkills(outcome.value)
      if (!skills) throw new Error("The machine returned an invalid skill list.")
      return skills
    },
    readSkillConflicts: async (scope, signal) => (await api.readSessionSkills(scope, signal)).conflicts,
    resolveSkillConflict: async (scope, winner, loser) => {
      const owner = transport
      if (!owner || !ownsSkills(scope) || winner === loser) return { status: "failed", message: "Refresh the active skill pair before choosing." }
      const outcome = await owner.request("session.resolveSkillConflict", { sessionID: scope.sessionID, input: { winner, loser } })
      if (!isCurrentConnection(owner) || !ownsSkills(scope)) return { status: "unknown", message: "The Session changed. Check its active skills before retrying." }
      if (outcome.status !== "ok") return { status: outcome.status === "unknown" ? "unknown" : "failed", message: describeOutcome(outcome, "Choose skill") }
      return { status: "ok", message: `Kept ${winner} for this Session.` }
    },
    archiveSession,
    restoreSession: (sessionID) => archiveSession(sessionID, false),
    renameSession,
    forkSession,
    moveSession,
    messageSubagent: (childID, text, delivery = "steer") => dispatchChild(childID, { text, delivery }),
    resumeSubagent: childID => dispatchChild(childID),
    removeSubagent: childID => container.state.team?.tasks.some(task => task.sessionID === childID && ["completed", "failed", "cancelled", "lost"].includes(task.state)) ? archiveSession(childID, true) : Promise.resolve({ status: "failed", message: "Stop this subagent before removing it." }),
    restoreSubagent: childID => archiveSession(childID, false),
    killTeamShell: (shellID, expectedPid) => controlShell(shellID, "stop", expectedPid),
    removeTeamShell: shellID => controlShell(shellID, "remove"),
    restoreTeamShell: shellID => controlShell(shellID, "restore"),
    restartTeamShell: (shellID, expectedPid) => controlShell(shellID, "restart", expectedPid),
    teamShellOutput: async (ownerID, shellID, cursor) => {
      const owner = transport
      const team = container.state.team
      if (!teamWatching || owner === undefined || team?.shellStatus !== "ready" ||
        !team.shells.some((shell) => shell.id === shellID && shell.ownerID === ownerID) &&
        !(openedTeamShell?.token === selectionToken && openedTeamShell.rootID === team.rootID && openedTeamShell.shellID === shellID && openedTeamShell.ownerID === ownerID)) throw new Error("Shell is not in this family.")
      const token = selectionToken
      openedTeamShell = { rootID: team.rootID, ownerID, shellID, token }
      const outcome = await owner.request("shell.output", { sessionID: ownerID, input: { id: shellID, cursor: cursor ?? 0, limit: shellOutputPageLimit }, timeoutMs: 5_000 })
      if (token !== selectionToken || !isCurrentConnection(owner) || container.state.team?.rootID !== team.rootID) throw new Error("The family changed during the output read.")
      if (outcome.status !== "ok") throw new Error(describeOutcome(outcome, "Terminal output"))
      const page = readShellOutputPage(outcome.value)
      if (!page) throw new Error(unreadablePage)
      return page
    },
    replyInSession: async (sessionID, text) => {
      if (!text.trim() || !container.state.team?.sideChats.some((chat) => chat.id === sessionID)) return "Choose a side chat of this Session."
      const messageID = createMessageID()
      const outcome = await request({ id: messageID, kind: "prompt", label: "Side chat reply", state: "sending", sessionID, operation: "session.prompt", input: { id: messageID, text: text.trim(), delivery: "steer" } }, { sessionID, placement: container.state.activeSessionID })
      return outcome.status === "ok" ? undefined : container.state.mutations.find((mutation) => mutation.id === messageID)?.detail ?? "The reply was not sent."
    },
    createSideChat: async () => {
      const owner = transport
      const team = container.state.team
      if (!teamWatching || owner === undefined || team?.sideChatStatus !== "ready") return { status: "failed", message: "Side chats are unavailable." }
      const rootID = team.rootID
      const token = selectionToken
      const id = options.createSessionID?.() ?? `ses_${crypto.randomUUID().replaceAll("-", "")}`
      const outcome = await owner.request("session.side-chat.create", { sessionID: rootID, input: { id }, timeoutMs: 10_000 })
      if (token !== selectionToken || !isCurrentConnection(owner) || container.state.team?.rootID !== rootID) return { status: "unknown", message: "The family changed; check the side-chat list before retrying." }
      if (outcome.status !== "ok") return teamActionFailure(outcome, "Create side chat")
      const data = typeof outcome.value === "object" && outcome.value !== null ? Reflect.get(outcome.value, "data") : undefined
      const info = readSessionInfo(data)
      if (info?.id !== id || info.parentID !== rootID || info.agent !== "btw") return { status: "unknown", message: "The device returned an unreadable side chat; check the list before retrying." }
      setState({ team: { ...container.state.team, sideChats: [{ id, title: info.title, updatedAt: info.updatedAt }, ...container.state.team.sideChats] } })
      return { status: "ok", sessionID: id }
    },
    selectWorkspace: (workspaceID) => {
      if (container.state.transport.kind !== "open" || container.state.connection.kind === "offline") return
      if (!container.state.sessionGroups.some((group) => group.id === workspaceID) || container.state.selectedWorkspaceID === workspaceID) return
      cancelSearch?.()
      sessionsToken += 1
      sessionPages = []
      setState({ selectedWorkspaceID: workspaceID, sessions: [], advertised: [], sessionListStatus: "loading", sessionListNotice: undefined, sessionRowsStale: false, sessionHasNext: false, sessionHasPrevious: false })
      void loadSessions(sessionsToken)
    },
    refreshSessions: () => {
      if (transport !== undefined && container.state.transport.kind === "open") applySessionsFrame(transport, "manual")
    },
    searchSessions: (query, filter = container.state.sessionFilter) => {
      if (container.state.transport.kind !== "open" || container.state.connection.kind === "offline") return
      if (container.state.sessionQuery === query && container.state.sessionFilter === filter) return
      cancelSearch?.()
      if (container.state.selectedWorkspaceID === undefined) {
        setState({ sessionQuery: query, sessionFilter: filter })
        return
      }
      sessionsToken += 1
      setState({ sessionQuery: query, sessionFilter: filter, sessionListStatus: "loading", sessionListNotice: undefined, sessionRowsStale: container.state.sessions.length > 0 })
      cancelSearch = schedule(() => {
        cancelSearch = undefined
        void loadSessions(sessionsToken)
      }, 250)
    },
    nextSessionsPage: async () => {
      const cursor = sessionPages.at(-1)?.next
      if (cursor !== undefined && container.state.sessionListStatus === "ready" && container.state.transport.kind === "open") await loadSessions(sessionsToken, cursor)
    },
    previousSessionsPage: async () => {
      const cursor = sessionPages[0]?.previous
      if (cursor !== undefined && container.state.sessionListStatus === "ready" && container.state.transport.kind === "open") await loadSessions(sessionsToken, cursor, "previous")
    },
    setSessionListAnchor: (sessionID) => { sessionListAnchor = sessionID },
    setDraft: (sessionID, text) => {
      if (sessionID !== container.state.activeSessionID) return
      const queued = container.state.queuedPromptDrafts
      setState({
        drafts: { ...container.state.drafts, [sessionID]: text },
        ...(queued?.[sessionID] !== undefined && text !== queued[sessionID] ? { queuedPromptDrafts: Object.fromEntries(Object.entries(queued).filter(([id]) => id !== sessionID)) } : {}),
      })
    },
    loadCatalog: async (target, options = {}) => {
      const owner = transport
      if (owner === undefined || container.state.transport.kind !== "open") return
      const key = catalogKey(target)
      const cached = container.state.catalogs[key]
      if (!options.refresh && cached && cached.status !== "error" && cached.commandStatus !== "error") return catalogReads.get(key)
      if (!isCurrentConnection(owner)) return
      if (!options.quiet) forgetCatalogRetry(key)
      if ("sessionID" in target && !catalogSources.has(key)) {
        const selected = container.state.selectedSessionInfo
        const view = container.state.view
        catalogSources.set(key, { location: selected?.id === target.sessionID ? catalogLocation(selected) : undefined, epoch: view?.id === target.sessionID ? view.sourceEpoch : undefined })
      }
      const commandKey = `commands:${key}`
      const start = (commandsOnly: boolean) => {
        const lane = commandsOnly ? commandKey : key
        const pending = catalogReads.get(lane)
        if (pending) return pending
        const read = owner.request("catalog.get", { ...target, ...(commandsOnly ? { input: { commandsOnly: true } } : {}) }).then(outcome => {
          if (catalogReads.get(lane) !== read || !isCurrentConnection(owner)) return
          if (outcome.status !== "ok" && container.state.transport.kind !== "open") return
          const value = outcome.status === "ok" ? readCatalog(outcome.value) : undefined
          const previous = container.state.catalogs[key]
          if (!previous) return
          const publish = (next: CatalogView) => setState({ catalogs: { ...container.state.catalogs, [key]: next } })
          if (commandsOnly) {
            if (value) publish({ ...previous, commandStatus: "ready", commands: value.commands })
            else if (previous.status !== "ready" && previous.commandStatus !== "ready") publish({ ...previous, commandStatus: "error" })
            return
          }
          if (value) {
            catalogReads.delete(commandKey)
            forgetCatalogRetry(key)
            publish(value)
            return
          }
          const unsupported = outcome.status === "failed" && outcome.error.code === "unknown_operation"
          if (previous.status === "ready" && !unsupported) return
          publish({ ...previous, status: unsupported ? "unsupported" : "error",
            message: outcome.status === "ok" ? "The device returned an unreadable catalog." : describeOutcome(outcome, "Catalog"),
          })
          if (outcome.status !== "ok" && (outcome.status !== "failed" || transientModelSwitchFailures.has(outcome.error.code))) scheduleCatalogRetry(target, key)
          else forgetCatalogRetry(key)
        }).finally(() => {
          if (catalogReads.get(lane) === read) catalogReads.delete(lane)
        })
        catalogReads.set(lane, read)
        return read
      }
      const loading = catalogReads.get(key)
      if (loading) {
        if (cached?.commandStatus !== "error") return loading
        const retry = start(true)
        setState({ catalogs: { ...container.state.catalogs, [key]: { ...cached, commandStatus: undefined } } })
        return retry
      }
      void start(true)
      const full = start(false)
      if (cached?.status !== "ready" && !(options.quiet && cached)) {
        const partial: CatalogView = { status: "loading", agents: [], models: [], commands: [], skills: [], references: [], resources: [],
          ...(cached?.commandStatus === "ready" ? { commandStatus: "ready", commands: cached.commands } : {}) }
        setState({ catalogs: { ...container.state.catalogs, [key]: partial } })
      }
      return full
    },
    findFiles: async (target, query, limit) => {
      if (!query.trim()) return { status: "failed", message: "Enter a file search query." }
      const key = catalogKey(target)
      const token = (fileTokens.get(key) ?? 0) + 1
      fileTokens.set(key, token)
      await fileReads.get(key)
      if (fileTokens.get(key) !== token) return { status: "failed", message: "Search superseded by a newer query." }
      const owner = transport
      if (owner === undefined || container.state.transport.kind !== "open") return { status: "failed", message: notConnectedPage }
      const generation = catalogGeneration
      const read = owner.request("fs.find", {
        ...( "sessionID" in target ? { sessionID: target.sessionID } : { workspaceID: target.workspaceID }),
        input: { query, ...(limit === undefined ? {} : { limit }) },
      }).then((outcome): FileFindResult => {
        if (generation !== catalogGeneration || !isCurrentConnection(owner) || fileTokens.get(key) !== token)
          return { status: "failed", message: "Search superseded by a newer query or connection." }
        if (outcome.status !== "ok") return { status: "failed", message: describeOutcome(outcome, "File search") }
        const files = readFileFind(outcome.value)
        return files === undefined ? { status: "failed", message: "The device returned unreadable file matches." } : { status: "ok", files }
      })
      fileReads.set(key, read)
      const result = await read
      if (fileReads.get(key) === read) {
        fileReads.delete(key)
        if (fileTokens.get(key) === token) fileTokens.delete(key)
      }
      return result
    },
    createSession: async (input) => {
      if (container.state.sessionCreation?.status === "creating" || container.state.sessionCreation?.status === "unknown") {
        latency.recordCreation("unavailable", container.state.sessionCreation.status === "creating" ? "in-flight" : "unresolved")
        return undefined
      }
      const scope = currentScope()
      const listed = scope === undefined ? undefined : queryClient.getQueryState<readonly RemoteWorkspaceInfo[]>(remoteKeys.workspaces(scope))
      const workspace = input.workspaceID !== undefined && listed?.status === "success" && listed.fetchStatus === "idle" ? listed.data?.find((item) => item.id === input.workspaceID) : undefined
      const deviceID = container.state.activeDeviceID
      if (!workspace || !deviceID) {
        latency.recordCreation("unavailable", !deviceID ? "device" : listed?.status !== "success" || listed.fetchStatus !== "idle" ? "workspace-list" : "workspace")
        setState({ notice: "Select an available workspace from the connected machine." })
        return undefined
      }
      return createSession({ id: options.createSessionID?.() ?? `ses_${crypto.randomUUID().replaceAll("-", "")}`, deviceID, workspace, status: "creating",
        ...(input.agent === undefined ? {} : { agent: input.agent }), ...(input.model === undefined ? {} : { model: input.model }),
        ...(input.prompt === undefined ? {} : { prompt: input.prompt }) }, false)
    },
    retrySessionCreation: async () => {
      const attempt = container.state.sessionCreation
      if (!attempt || attempt.status === "creating") return undefined
      return createSession(attempt, true)
    },
    dismissSessionCreation: () => {
      if (container.state.sessionCreation?.status !== "creating") setState({ sessionCreation: undefined })
    },
    reloadMessages,
    loadOlderMessages,
    loadNewerMessages,
    openHistoryAt,
    findInHistory,
    cancelHistoryJump: cancelJump,
    readAt,
    followLatest,
    loadCompactions,
    stepCompactions,
    loadOversizedMessage,
    loadMcpApp: async (sessionID, messageID, callID) => {
      const owner = transport
      const token = selectionToken
      if (!owner || owner.status().kind !== "open" || container.state.activeSessionID !== sessionID) return undefined
      const outcome = await owner.request("mcp.app.view", { sessionID, input: { messageID, callID }, timeoutMs: 15_000 })
      if (transport !== owner || owner.status().kind !== "open" || selectionToken !== token || container.state.activeSessionID !== sessionID || outcome.status !== "ok") return undefined
      const value = outcome.value
      if (!value || typeof value !== "object" || !("data" in value)) return undefined
      return isAppView(value.data) ? value.data : undefined
    },
    callMcpAppTool: async (sessionID, messageID, callID, tool, args) => {
      const owner = transport
      const token = selectionToken
      if (!owner || owner.status().kind !== "open" || container.state.activeSessionID !== sessionID) return undefined
      const input = args ? { messageID, callID, tool, arguments: args } : { messageID, callID, tool }
      const outcome = await owner.request("mcp.app.call", { sessionID, input, timeoutMs: 30_000 })
      if (transport !== owner || owner.status().kind !== "open" || selectionToken !== token || container.state.activeSessionID !== sessionID || outcome.status !== "ok") return undefined
      const value = outcome.value
      if (!value || typeof value !== "object" || !("data" in value)) return undefined
      return value.data
    },
    readMcpAppResource: async (sessionID, messageID, callID, uri) => {
      const owner = transport
      const token = selectionToken
      if (!owner || owner.status().kind !== "open" || container.state.activeSessionID !== sessionID) return undefined
      const outcome = await owner.request("mcp.app.resource", { sessionID, input: { messageID, callID, uri }, timeoutMs: 15_000 })
      if (transport !== owner || owner.status().kind !== "open" || selectionToken !== token || container.state.activeSessionID !== sessionID || outcome.status !== "ok") return undefined
      const value = outcome.value
      if (!value || typeof value !== "object" || !("data" in value)) return undefined
      return value.data
    },
    openSessionHtml: async (input) => {
      const owner = transport
      const token = selectionToken
      const owns = () => owner !== undefined && isCurrentConnection(owner) && owner.status().kind === "open" &&
        token === selectionToken && input.deviceID === container.state.activeDeviceID && input.sessionID === container.state.activeSessionID
      if (!owner || !owns()) throw new Error("Session unavailable")
      const outcome = await owner.request("session.file.open", { sessionID: input.sessionID, input: { path: input.path }, timeoutMs: 120_000 })
      if (!owns()) throw new Error("Session changed; the open outcome is unknown")
      if (outcome.status !== "ok") throw new Error(outcome.status === "unavailable" ? outcome.reason : outcome.error.message)
      if (typeof outcome.value !== "object" || outcome.value === null || !("started" in outcome.value) || outcome.value.started !== true)
        throw new Error("The Session machine did not confirm that its opener started")
    },
    resolveArtifact: async (input, signal) => {
      const video = videoFormat(input.artifactID)
      if (video && (input.path !== undefined || input.subpath !== undefined)) throw new Error("Invalid video reference")
      const owner = transport
      const token = selectionToken
      const owns = () => owner !== undefined && isCurrentConnection(owner) && owner.status().kind === "open" && !signal.aborted &&
        token === selectionToken && input.deviceID === container.state.activeDeviceID && input.sessionID === container.state.activeSessionID
      if (!owner || !owns()) throw new Error("Session unavailable")
      const outcome = await owner.request("session.artifact.resolve", { sessionID: input.sessionID, signal, timeoutMs: 120_000,
        input: { ...(input.path ? { path: input.path } : {}), ...(input.artifactID ? { artifactID: input.artifactID } : {}), ...(input.subpath ? { subpath: input.subpath } : {}) } })
      if (!owns()) throw new Error("Session changed during preview")
      if (outcome.status !== "ok") throw artifactFailure(outcome, !!video)
      const value = outcome.value
      if (!value || typeof value !== "object" || !("artifactID" in value) || typeof value.artifactID !== "string" ||
        !("displayName" in value) || typeof value.displayName !== "string" ||
        !("resolvedPath" in value) || typeof value.resolvedPath !== "string" ||
        !("kind" in value) || typeof value.kind !== "string" ||
        !("mime" in value) || typeof value.mime !== "string" ||
        !("size" in value) || typeof value.size !== "number" ||
        !("modifiedMs" in value) || typeof value.modifiedMs !== "number" ||
        !("revision" in value) || typeof value.revision !== "string" ||
        !("status" in value) || typeof value.status !== "string" ||
        !("ownerSessionID" in value) || typeof value.ownerSessionID !== "string") throw new Error("Invalid artifact resolution")
      const offered: readonly unknown[] = "actions" in value && Array.isArray(value.actions) ? value.actions : []
      const actions = offered.filter((item): item is string => typeof item === "string")
      if (video && (value.artifactID !== input.artifactID || value.ownerSessionID !== input.sessionID || value.resolvedPath !== input.artifactID ||
        value.kind !== video.kind || offered.length !== actions.length || !video.requiredActions.every(action => actions.includes(action)) ||
        value.mime !== video.mime || value.status !== "ready" || !value.revision.trim() || !Number.isSafeInteger(value.size) || value.size < 1 || value.size > video.limit))
        throw new Error("Invalid video resolution")
      return {
        artifactID: value.artifactID,
        ownerSessionID: value.ownerSessionID,
        runID: "runID" in value && typeof value.runID === "string" ? value.runID : undefined,
        displayName: value.displayName,
        resolvedPath: value.resolvedPath,
        kind: value.kind,
        mime: value.mime,
        size: value.size,
        modifiedMs: value.modifiedMs,
        revision: value.revision,
        status: value.status,
        reportEntry: "reportEntry" in value && typeof value.reportEntry === "string" ? value.reportEntry : undefined,
        entryCount: "entryCount" in value && typeof value.entryCount === "number" ? value.entryCount : undefined,
        actions,
      }
    },
    listArtifact: async (input, signal) => {
      const owner = transport
      const token = selectionToken
      const owns = () => owner !== undefined && isCurrentConnection(owner) && owner.status().kind === "open" && !signal.aborted &&
        token === selectionToken && input.deviceID === container.state.activeDeviceID && input.sessionID === container.state.activeSessionID
      if (!owner || !owns()) throw new Error("Session unavailable")
      const outcome = await owner.request("session.artifact.list", { sessionID: input.sessionID, signal, timeoutMs: 120_000,
        input: {
          ...(input.artifactID ? { artifactID: input.artifactID } : {}),
          ...(input.path ? { path: input.path } : {}),
          ...(input.subpath ? { subpath: input.subpath } : {}),
          ...(input.filter ? { filter: input.filter } : {}),
          ...(input.kind ? { kind: input.kind } : {}),
          ...(input.cursor ? { cursor: input.cursor } : {}),
          ...(input.limit !== undefined ? { limit: input.limit } : {}),
        } })
      if (!owns()) throw new Error("Session changed during preview")
      if (outcome.status !== "ok") throw new Error(outcome.status === "unavailable" ? outcome.reason : outcome.error.message)
      const value = outcome.value
      if (!value || typeof value !== "object" || !("artifactID" in value) || typeof value.artifactID !== "string" ||
        !("revision" in value) || typeof value.revision !== "string" ||
        !("subpath" in value) || typeof value.subpath !== "string" ||
        !("totalCount" in value) || typeof value.totalCount !== "number" ||
        !("items" in value) || !Array.isArray(value.items)) throw new Error("Invalid artifact listing")
      const items = value.items.flatMap((entry) => {
        if (!entry || typeof entry !== "object" || !("path" in entry) || typeof entry.path !== "string" ||
          !("name" in entry) || typeof entry.name !== "string" ||
          !("kind" in entry) || typeof entry.kind !== "string" ||
          !("mime" in entry) || typeof entry.mime !== "string" ||
          !("size" in entry) || typeof entry.size !== "number" ||
          !("modifiedMs" in entry) || typeof entry.modifiedMs !== "number" ||
          !("revision" in entry) || typeof entry.revision !== "string") return []
        return [{
          path: entry.path,
          name: entry.name,
          kind: entry.kind,
          mime: entry.mime,
          size: entry.size,
          modifiedMs: entry.modifiedMs,
          revision: entry.revision,
          thumbnail: "thumbnail" in entry && typeof entry.thumbnail === "boolean" ? entry.thumbnail : undefined,
        }]
      })
      return {
        artifactID: value.artifactID,
        revision: value.revision,
        subpath: value.subpath,
        totalCount: value.totalCount,
        items,
        nextCursor: "nextCursor" in value && typeof value.nextCursor === "string" ? value.nextCursor : undefined,
        reportEntry: "reportEntry" in value && typeof value.reportEntry === "string" ? value.reportEntry : undefined,
      }
    },
    readArtifact: async (input, signal) => {
      const video = videoFormat(input.artifactID)
      if (video && (input.path !== input.artifactID || input.resource !== undefined || !input.expectedRevision?.trim() ||
        !Number.isSafeInteger(input.offset) || input.offset < 0 || !Number.isSafeInteger(input.length) || input.length < 1 ||
        input.length > videoRange || input.offset + input.length > video.limit)) throw new Error("Invalid video range")
      const owner = transport
      const token = selectionToken
      const owns = () => owner !== undefined && isCurrentConnection(owner) && owner.status().kind === "open" && !signal.aborted &&
        token === selectionToken && input.deviceID === container.state.activeDeviceID && input.sessionID === container.state.activeSessionID
      if (!owner || !owns()) throw new Error("Session unavailable")
      const outcome = await owner.request("session.artifact.read", { sessionID: input.sessionID, signal, timeoutMs: 120_000,
        input: {
          path: input.path,
          offset: input.offset,
          length: input.length,
          ...(input.resource ? { resource: input.resource } : {}),
          ...(input.artifactID ? { artifactID: input.artifactID } : {}),
          ...(input.expectedRevision ? { expectedRevision: input.expectedRevision } : {}),
        } })
      if (!owns()) throw new Error("Session changed during preview")
      if (outcome.status !== "ok") throw artifactFailure(outcome, !!video)
      const value = outcome.value
      if (!value || typeof value !== "object" || !("data" in value) || !(value.data instanceof Uint8Array) ||
        !("size" in value) || typeof value.size !== "number" || !Number.isSafeInteger(value.size) || value.size < 0 ||
        value.data.length !== Math.min(input.length, Math.max(0, value.size - input.offset))) throw new Error("Invalid artifact range")
      if (video && (value.size > video.limit || value.data.length !== input.length || !("revision" in value) || value.revision !== input.expectedRevision ||
        !("mime" in value) || value.mime !== video.mime)) throw new Error("Video changed during transfer")
      return {
        data: value.data,
        size: value.size,
        revision: "revision" in value && typeof value.revision === "string" ? value.revision : undefined,
        mime: "mime" in value && typeof value.mime === "string" ? value.mime : undefined,
      }
    },
    loadSessionFile: async (input, signal) => {
      const owner = transport
      const token = selectionToken
      const owns = () => owner !== undefined && isCurrentConnection(owner) && owner.status().kind === "open" &&
        token === selectionToken && input.deviceID === container.state.activeDeviceID && input.sessionID === container.state.activeSessionID
      if (!owner || !owns() || signal.aborted) throw new Error("Session file unavailable")
      const outcome = await owner.request("session.file.read", { sessionID: input.sessionID, input: { path: input.path }, signal, timeoutMs: 120_000 })
      if (!owns() || signal.aborted) throw new Error("Session file unavailable")
      if (outcome.status !== "ok") throw new Error(outcome.status === "unavailable" ? outcome.reason : outcome.error.message)
      const value = outcome.value
      if (typeof value !== "object" || value === null || !("data" in value) || !(value.data instanceof Uint8Array) || value.data.length > 4 * 1024 * 1024)
        throw new Error("Invalid file response")
      return value.data
    },
    loadAttachmentFile: async (input, signal) => {
      const owner = transport
      const token = selectionToken
      const owns = () => owner !== undefined && isCurrentConnection(owner) && owner.status().kind === "open" &&
        token === selectionToken && input.deviceID === container.state.activeDeviceID && input.sessionID === container.state.activeSessionID
      if (!owner || !owns() || signal.aborted) throw new Error("Attachment unavailable")
      if (!/^[0-9a-f]{64}$/.test(input.digest) || !Number.isSafeInteger(input.bytes) || input.bytes < 0 || input.bytes > RemoteLimits.maxAttachmentBytes)
        throw new Error("Invalid attachment")
      const outcome = await owner.request("session.attachment.read", { sessionID: input.sessionID, input: { digest: input.digest },
        timeoutMs: 120_000, moqAttachment: { deviceID: input.deviceID }, signal })
      if (outcome.status !== "ok") throw new Error("Attachment unavailable")
      const asset = outcome.value
      if (typeof asset !== "object" || asset === null || !("release" in asset) || typeof asset.release !== "function")
        throw new Error("Invalid attachment")
      try {
        if (!owns() || signal.aborted) throw new Error("Attachment unavailable")
        if (!("mime" in asset) || asset.mime !== input.mime || !("data" in asset) || !(asset.data instanceof Uint8Array) || asset.data.byteLength !== input.bytes)
          throw new Error("Invalid attachment")
        const data = Uint8Array.from(asset.data)
        const hash = await crypto.subtle.digest("SHA-256", data)
        if (!owns() || signal.aborted) throw new Error("Attachment unavailable")
        if (Array.from(new Uint8Array(hash), (byte) => byte.toString(16).padStart(2, "0")).join("") !== input.digest)
          throw new Error("Invalid attachment")
        return new Blob([data], { type: "application/octet-stream" })
      } finally {
        asset.release()
      }
    },
    loadImageSource: (input) => {
      const owner = transport
      if (!owner || owner.status().kind !== "open" || input.deviceID !== container.state.activeDeviceID)
        return Promise.reject(new Error("Attachment unavailable"))
      if (!/^[0-9a-f]{64}$/.test(input.digest) || !["image/png", "image/jpeg", "image/gif", "image/webp"].includes(input.mime))
        return Promise.reject(new Error("Invalid attachment"))
      if (imageScope?.deviceID !== input.deviceID || imageScope.sessionID !== input.sessionID) {
        clearImageSources()
        imageScope = { deviceID: input.deviceID, sessionID: input.sessionID }
      }
      const cached = imageSources.get(input.digest)
      if (cached !== undefined) {
        if (cached.mime !== input.mime) return Promise.reject(new Error("Invalid attachment"))
        imageSources.delete(input.digest)
        imageSources.set(input.digest, cached)
        return cached.promise
      }
      const controller = new AbortController()
      const token = selectionToken
      const promise = (async () => {
        const outcome = await owner.request("session.attachment.read", { sessionID: input.sessionID, input: { digest: input.digest }, timeoutMs: 120_000,
          moqAttachment: { deviceID: input.deviceID }, signal: controller.signal })
        if (outcome.status !== "ok") throw new Error("Attachment unavailable")
        const asset = outcome.value
        if (typeof asset !== "object" || asset === null || !("release" in asset) || typeof asset.release !== "function")
          throw new Error("Invalid attachment")
        let source: string
        try {
          controller.signal.throwIfAborted()
          if (token !== selectionToken || !isCurrentConnection(owner) || owner.status().kind !== "open")
            throw new Error("Attachment unavailable")
          if (!("mime" in asset) || asset.mime !== input.mime || !("data" in asset) || !(asset.data instanceof Uint8Array) || asset.data.byteLength > 10 * 1024 * 1024)
            throw new Error("Invalid attachment")
          const parts: string[] = []
          for (let offset = 0; offset < asset.data.length; offset += 24_576)
            parts.push(btoa(String.fromCharCode(...asset.data.subarray(offset, offset + 24_576))))
          source = `data:${input.mime};base64,${parts.join("")}`
        } finally {
          asset.release()
        }
        const entry = imageSources.get(input.digest)
        if (entry?.controller === controller) {
          imageSources.set(input.digest, { ...entry, size: source.length })
          let size = [...imageSources.values()].reduce((total, value) => total + (value.size ?? 0), 0)
          let count = [...imageSources.values()].filter((value) => value.size !== undefined).length
          for (const [digest, value] of imageSources) {
            if (size <= 8 * 1024 * 1024 && count <= 32) break
            if (value.size === undefined) continue
            imageSources.delete(digest)
            size -= value.size
            count--
          }
        }
        return source
      })().catch((error: unknown) => {
        if (imageSources.get(input.digest)?.promise === promise) imageSources.delete(input.digest)
        throw error
      })
      imageSources.set(input.digest, { mime: input.mime, controller, promise })
      return promise
    },
    loadShellOutputPage,
    switchModel: async (model) => {
      const sessionID = container.state.activeSessionID
      if (sessionID === undefined) return false
      const outcome = await request({ id: `model_${now()}_${createMessageID()}`, kind: "model", label: "Switch model", state: "sending",
        sessionID, operation: "session.switchModel", input: model === undefined ? {} : { model } }, { sessionID })
      if (outcome.status === "ok" && model === undefined) {
        const view = container.state.view
        const info = container.state.selectedSessionInfo
        setState({
          ...(view?.id === sessionID ? { view: { ...view, model: undefined, autoModel: true } } : {}),
          ...(info?.id === sessionID ? { selectedSessionInfo: { ...info, model: undefined, modelLabel: undefined } } : {}),
        })
      }
      return outcome.status === "ok"
    },
    switchAgent: async (agent) => {
      const sessionID = container.state.activeSessionID
      if (sessionID === undefined) return false
      const outcome = await request({ id: `agent_${now()}_${createMessageID()}`, kind: "agent", label: "Switch agent", state: "sending",
        sessionID, operation: "session.switchAgent", input: { agent } }, { sessionID })
      return outcome.status === "ok"
    },
    activateSkill: async (skill) => {
      const sessionID = container.state.activeSessionID
      if (sessionID === undefined || !skill.trim() || placementStandalone(sessionID) || container.state.activeDeviceID === undefined) return false
      const id = createMessageID()
      return acceptSend({ id, kind: "skill", label: `Load ${skill}`, state: "sending", phase: "admitting", sessionID,
        operation: "session.skill", input: { id, skill } }, {})
    },
    sendPrompt: async (input) => {
      const sessionID = container.state.activeSessionID
      const text = input.text.trim()
      if (sessionID === undefined) {
        setState({ notice: "Select a session before sending a prompt." })
        return false
      }
      if (placementStandalone(sessionID) || container.state.activeDeviceID === undefined) return false
      if (text.length === 0 && !input.files?.length && !input.agents?.length && !input.skills?.length) return false
      if (input.skills !== undefined && (input.skills.length > RemoteLimits.maxPromptSkills || input.skills.some((id) => !id.trim() || id.length > 128))) return false
      const queuedDraft = container.state.queuedPromptDrafts?.[sessionID]
      const delivery = queuedDraft !== undefined && queuedDraft.trim() === text ? "queue" : input.delivery
      const payload = { text, delivery,
        ...(input.agents === undefined ? {} : { agents: input.agents }),
        ...(input.skills?.length ? { metadata: { skills: input.skills.map((id) => ({ id })) } } : {}) }
      let stagedText: string | undefined
      try {
        assertRemoteRequestSize("session.prompt", sessionID, { ...payload, ...(input.files === undefined ? {} : { files: input.files.map((file) => file.uri.startsWith("data:") ? { ...file, uri: `ycoding-upload://${"x".repeat(36)}` } : file) }) })
      } catch {
        const bytes = new TextEncoder().encode(text)
        if (new TextDecoder().decode(bytes) !== text) {
          setState({ uploadError: "The message contains invalid Unicode and cannot be staged." })
          return false
        }
        if (bytes.length > RemoteLimits.maxAttachmentBytes) {
          setState({ uploadError: "Prompt text must be 20 MiB or smaller." })
          return false
        }
        stagedText = Array.from({ length: Math.ceil(bytes.length / 21000) }, (_, index) => btoa(String.fromCharCode(...bytes.subarray(index * 21000, (index + 1) * 21000)))).join("")
        if (!requestFits("session.prompt", sessionID, { ...payload, text: "", textUpload: `ycoding-upload://${"x".repeat(36)}` }, input.files)) return false
      }
      const messageID = input.id ?? createMessageID()
      const accepted = acceptSend({ id: messageID, kind: "prompt", label: delivery === "queue" ? "Queued prompt" : "Prompt", state: "sending", phase: "preparing",
        created: now(), sessionID, operation: "session.prompt", input: { id: messageID, ...payload,
          ...(input.files === undefined ? {} : { files: input.files }) } }, { ...input, stagedText })
      if (accepted && queuedDraft !== undefined && queuedDraft.trim() === text) {
        const queued = container.state.queuedPromptDrafts
        setState({ queuedPromptDrafts: Object.fromEntries(Object.entries(queued ?? {}).filter(([id]) => id !== sessionID)) })
      }
      return accepted
    },
    runCommand: async (input) => {
      const sessionID = container.state.activeSessionID
      if (sessionID === undefined || !input.command.trim() || placementStandalone(sessionID) || container.state.activeDeviceID === undefined) return false
      if (!requestFits("session.command", sessionID, { command: input.command, arguments: input.arguments, delivery: input.delivery, agents: input.agents }, input.files)) return false
      const id = createMessageID()
      return acceptSend({ id, kind: "command", label: `/${input.command}`, state: "sending", phase: "preparing", created: now(), sessionID, operation: "session.command",
        input: { id, command: input.command, delivery: input.delivery,
          ...(input.arguments === undefined ? {} : { arguments: input.arguments }),
          ...(input.files === undefined ? {} : { files: input.files }), ...(input.agents === undefined ? {} : { agents: input.agents }) },
      }, input)
    },
    cancelUpload: () => cancelUpload("Attachment upload cancelled. Files were not sent.", true),
    compactSession: async () => {
      const sessionID = container.state.activeSessionID
      if (sessionID === undefined || container.state.transport.kind !== "open" || container.state.connection.kind === "offline") return false
      if (container.state.mutations.some((entry) => entry.operation === "session.compact" && entry.sessionID === sessionID && entry.state === "sending")) return false
      const id = `cmp_${crypto.randomUUID().replaceAll("-", "")}`
      const outcome = await request({ id, kind: "compact", label: "Compact context", state: "sending", sessionID,
        operation: "session.compact", input: { id, returnOnAdmission: true } }, { sessionID })
      return outcome.status === "ok"
    },
    retryMutation: async (id) => {
      const progress = sends.get(id)
      if (progress) {
        if (progress.deviceID !== container.state.activeDeviceID || progress.mutation.sessionID !== container.state.activeSessionID || container.state.transport.kind !== "open" || container.state.connection.kind === "offline") return
        progress.cancelRetry?.()
        progress.cancelRetry = undefined
        progress.retryAttempt = 0
        await progressSend(progress, true)
        return
      }
      const mutation = container.state.mutations.find((entry) => entry.id === id)
      if (!mutation || mutation.state === "sending") return
      if (mutation.kind === "remove") {
        if (mutation.state === "unknown" && transport) await reconcileLifecycle(transport, mutation.sessionID, mutation.id)
        return
      }
      const owner = transport
      const token = selectionToken
      const outcome = await request({ ...mutation, state: "sending", detail: undefined }, { sessionID: mutation.kind === "permission" && typeof mutation.input.requestID === "string" && mutation.sessionID !== undefined
        ? permissionSession(mutation.input.requestID, mutation.sessionID) : mutation.sessionID })
      if (mutation.kind === "review" && outcome.status === "ok" && mutation.sessionID && owner &&
        token === selectionToken && isCurrentConnection(owner) && container.state.activeSessionID === mutation.sessionID)
        void loadReview(owner, mutation.sessionID, token)
      if (mutation.sessionID && isGoalSetting(mutation)) applyAutonomyResponse(outcome, mutation.sessionID)
    },
    dismissMutation: (id) => {
      if (container.state.mutations.some(entry => entry.id === id && entry.kind === "remove" && entry.state !== "failed")) return
      dismissSend(id)
    },
    dismissMutationToast: (id) => {
      setState({ mutationToasts: (container.state.mutationToasts ?? []).filter((entry) => entry.id !== id) })
    },
    readNotification: async (id) => {
      const entry = delivery.entries().find((item) => item.id === id)
      if (entry !== undefined && !entry.synced) {
        delivery.remove([id])
        resolveNoticeTitles()
        publishNotices()
        return
      }
      if (entry === undefined && noticeSequence(id) === undefined) return
      await readNotices("notice.read", { ids: [id] })
    },
    readAllNotifications: async () => {
      delivery.remove(delivery.entries().filter((entry) => !entry.synced).map((entry) => entry.id))
      resolveNoticeTitles()
      publishNotices()
      await readNotices("notice.readAll")
    },
    loadMoreNotifications: loadMoreNotices,
    reloadNotifications: async () => {
      const owner = transport
      if (owner !== undefined) await loadNotices(owner)
    },
    editPendingInput: async (messageID, expectedRevision, text) => {
      const owner = transport
      const sessionID = container.state.activeSessionID
      const view = container.state.view
      if (!owner || !sessionID || view?.id !== sessionID || !isCurrentConnection(owner)) return "Reconnect before editing pending messages."
      const current = view.messages.find(message => message.id === messageID)
      if (current?.kind !== "user" || current.state !== "pending" || current.editRevision !== expectedRevision || !Number.isSafeInteger(expectedRevision) || expectedRevision < 0)
        return "That pending message changed. Review the queue before editing it again."
      if (!text.trim() || text === current.text) return "Enter different, nonempty text."
      const token = selectionToken
      const selected = () => token === selectionToken && isCurrentConnection(owner) && container.state.activeSessionID === sessionID && container.state.view?.sourceEpoch === view.sourceEpoch
      headValidator = undefined
      const outcome = await owner.request("session.pending.edit", { sessionID, input: { messageID, expectedRevision, text }, signal: selectionReads.signal }).catch(() => undefined)
      const unknown = "Edit not confirmed. Review the pending queue before trying again."
      if (!selected()) return unknown
      await loadPendingInputs(owner, sessionID, token).catch(() => undefined)
      if (!selected() || !outcome) return unknown
      if (outcome.status !== "ok") return describeOutcome(outcome, "Edit pending message")
      const revision = pendingEditRevision(outcome.value)
      if (revision === undefined || revision <= expectedRevision) return unknown
      const refreshed = container.state.view?.messages.find(message => message.id === messageID)
      if (refreshed?.kind === "user" && refreshed.state === "pending" && refreshed.editRevision === expectedRevision)
        return "Edit saved, but the queue has not refreshed. Reopen the Session to review the saved message."
      return undefined
    },
    settlePendingInput: async (kind, messageID) => {
      const owner = transport
      const sessionID = container.state.activeSessionID
      if (owner === undefined || sessionID === undefined) return "Pending messages are unavailable while the relay connection is closed."
      const token = selectionToken
      headValidator = undefined
      const outcome = await owner.request(kind === "remove" ? "session.pending.remove" : "session.pending.steer", { sessionID, input: { messageID } })
      if (token !== selectionToken || !isCurrentConnection(owner) || container.state.activeSessionID !== sessionID) return undefined
      await loadPendingInputs(owner, sessionID, token)
      if (outcome.status === "ok") return undefined
      if (outcome.status === "unavailable") return describeOutcome(outcome, kind === "remove" ? "Remove" : "Steer now")
      if (outcome.error.code === "not_found") return "That input is no longer pending."
      if (outcome.error.code === "subagent_read_only") return "Subagent Sessions are read-only."
      return describeOutcome(outcome, kind === "remove" ? "Remove" : "Steer now")
    },
    deleteMessage: async (messageID) => {
      const owner = transport
      const sessionID = container.state.activeSessionID
      if (owner === undefined || sessionID === undefined) return "Connect to the device before deleting a message."
      const token = selectionToken
      headValidator = undefined
      const outcome = await owner.request("session.message.delete", { sessionID, input: { messageID } })
      if (token !== selectionToken || !isCurrentConnection(owner) || container.state.activeSessionID !== sessionID) return undefined
      if (outcome.status === "ok") return undefined
      if (outcome.status === "failed") {
        if (outcome.error.code === "message_read") return "YCoding has already read this message."
        if (outcome.error.code === "message_not_owned") return "You can only delete your own messages."
        if (outcome.error.code === "not_found") return "This message is no longer available."
        if (outcome.error.code === "subagent_read_only") return "Subagent Sessions are read-only."
      }
      return describeOutcome(outcome, "Delete message")
    },
    rateReply: async (messageID, rating) => {
      const owner = transport
      const sessionID = container.state.activeSessionID
      if (owner === undefined || sessionID === undefined) return "Connect to the device before rating a reply."
      const outcome = await owner.request("session.message.rate", { sessionID, input: { messageID, ...(rating === undefined ? {} : { rating }) } })
      if (outcome.status === "ok" || !isCurrentConnection(owner) || container.state.activeSessionID !== sessionID) return undefined
      return describeOutcome(outcome, "Rate reply")
    },
    loadScenarios,
    saveScenario: (key, scenario) => changeScenario(key, "save", { ...(scenario.id === undefined ? {} : { scenarioID: scenario.id }), label: scenario.label, revision: scenario.revision, content: encodeScenarioContent({ ...scenario.content, selected: scenario.content.selected ?? null }) }),
    forkScenario: (key, from, label, id) => changeScenario(key, "fork", { ...(id === undefined ? {} : { scenarioID: id }), from, label, revision: 0, expectedHead: scenarioHead(key) }),
    restoreScenario: (key, from, id) => changeScenario(key, "restore", { ...(id === undefined ? {} : { scenarioID: id }), from, label: "Restored", revision: 0, expectedHead: scenarioHead(key) }),
    regenerateReply: async (messageID) => {
      const owner = transport
      const sessionID = container.state.activeSessionID
      if (owner === undefined || sessionID === undefined) return "Connect to the device before regenerating a reply."
      const outcome = await owner.request("session.regenerate", { sessionID, input: { messageID } })
      if (outcome.status === "ok" || !isCurrentConnection(owner) || container.state.activeSessionID !== sessionID) return undefined
      return describeOutcome(outcome, "Regenerate reply")
    },
    readForeground,
    interruptForeground,
    stopJustSent: (expectedSessionID) => {
      const sessionID = container.state.activeSessionID
      const sent = sessionID === undefined ? undefined : container.state.justSent?.[sessionID]
      if (sessionID === undefined || sent === undefined) return false
      const foreground = expectedSessionID !== undefined
      if (foreground && (expectedSessionID !== sessionID || !sent.origin || sent.origin !== foregroundOrigin(sessionID))) return false
      if (sent.stop) return true
      setState({ justSent: { ...container.state.justSent, [sessionID]: { ...sent, stop: true, foreground } } })
      return true
    },
    interrupt: async (expectedSessionID) => {
      const sessionID = container.state.activeSessionID
      if (sessionID === undefined || (expectedSessionID !== undefined && expectedSessionID !== sessionID) ||
        container.state.transport.kind !== "open" || container.state.connection.kind === "offline") return
      if (container.state.mutations.some((entry) => entry.kind === "interrupt" && entry.sessionID === sessionID && entry.state === "sending")) return
      await request(
        {
          id: `interrupt_${createMessageID()}`,
          kind: "interrupt",
          label: "Interrupt",
          state: "sending",
          sessionID,
          operation: "session.interrupt",
          input: { signalOnly: true },
        },
        { sessionID },
      )
    },
    dismissPrediction: (sessionID, scope, source) => {
      if (!sessionID || !scope || !source) return
      const current = container.state.dismissedPredictions
      if (current.some((item) => item.sessionID === sessionID && item.scope === scope && item.source === source)) return
      setState({ dismissedPredictions: [...current.filter((item) => item.scope !== scope), { sessionID, scope, source }].slice(-32) })
    },
    requestPrediction: async (input) => {
      const sessionID = container.state.activeSessionID
      if (sessionID === undefined) return false
      const token = selectionToken
      const hint = input.hint?.trim().slice(0, 2000)
      setState({ dismissedPredictions: container.state.dismissedPredictions.filter((item) => item.sessionID !== sessionID) })
      const outcome = await request({
        id: `prediction_${now()}_${createMessageID()}`,
        kind: "prediction",
        label: "Suggest next message",
        state: "sending",
        sessionID,
        operation: "session.prediction",
        input: { memory: [...input.memory], ...(hint ? { hint } : {}) },
      }, { sessionID })
      if (token !== selectionToken || container.state.activeSessionID !== sessionID) return false
      if (outcome.status === "ok" && predictionUnavailable(outcome.value)) {
        setState({ notice: "No suggestion available for the latest reply" })
        return false
      }
      return outcome.status === "ok"
    },
    requestPromptGenerate: async (input) => {
      const intent = input.intent.trim().slice(0, 4000)
      if (!intent) {
        setState({ notice: "Add what you want after /prompt" })
        return false
      }
      let sessionID = container.state.activeSessionID
      if (input.workspaceID !== undefined) {
        if (input.mode === "steer" || input.mode === "queue") return false
        const created = await api.createSession({
          workspaceID: input.workspaceID,
          ...(input.agent === undefined ? {} : { agent: input.agent }),
          ...(input.model === undefined ? {} : { model: input.model }),
        })
        if (created === undefined) return false
        sessionID = created
      }
      if (sessionID === undefined) return false
      const token = selectionToken
      const outcome = await request({
        id: `prompt_generate_${now()}_${createMessageID()}`,
        kind: "promptGenerate",
        label: "Generate prompt",
        state: "sending",
        sessionID,
        operation: "session.promptGenerate",
        input: { mode: input.mode, intent, memory: [...input.memory] },
      }, { sessionID })
      if (token !== selectionToken || container.state.activeSessionID !== sessionID) return false
      if (outcome.status !== "ok") return false
      if (predictionUnavailable(outcome.value)) {
        setState({ notice: "No prompt could be generated" })
        return false
      }
      const text = generatedPromptText(outcome.value)
      if (text === undefined) return false
      if ((container.state.drafts[sessionID] ?? "") !== "") {
        setState({ notice: "Draft not empty; generated prompt discarded" })
        return false
      }
      const next = input.mode === "goal" ? `/goal ${text}` : text
      const queued = container.state.queuedPromptDrafts ?? {}
      setState({
        drafts: { ...container.state.drafts, [sessionID]: next },
        queuedPromptDrafts: input.mode === "queue" ? { ...queued, [sessionID]: next } : Object.fromEntries(Object.entries(queued).filter(([id]) => id !== sessionID)),
        promptDraftFocus: { sessionID, revision: (container.state.promptDraftFocus?.revision ?? 0) + 1 },
      })
      return true
    },
    replyPermission: async (id, reply) => {
      const sessionID = container.state.activeSessionID
      if (sessionID === undefined) return
      if (container.state.mutations.some((entry) => entry.kind === "permission" && entry.input.requestID === id && entry.state === "sending")) return
      const target = permissionSession(id, sessionID)
      const token = selectionToken
      const owner = transport
      const outcome = await request(
        {
          id: `permission_${id}_${reply}`,
          kind: "permission",
          label: `Permission ${reply}`,
          state: "sending",
          sessionID,
          operation: "session.permission.reply",
          input: { requestID: id, reply },
        },
        { sessionID: target },
      )
      if (token === selectionToken && container.state.activeSessionID === sessionID && owner !== undefined && isCurrentConnection(owner)) settleRequest(id, outcome)
    },
    replyGuardrail: (id, reply) => sendGuardrail(id, reply),
    cancelGuardrail: (id) => sendGuardrail(id, "cancel"),
    retryGuardrail: (id) => sendGuardrail(id, "retry"),
    replyForm: async (formID, answer) => {
      const sessionID = container.state.activeSessionID
      if (sessionID === undefined || !ownsPendingForm(formID, sessionID)) return
      const token = selectionToken
      const outcome = await request(
        {
          id: `form_${formID}_${now()}`,
          kind: "form",
          label: "Answer",
          state: "sending",
          sessionID,
          operation: "session.form.reply",
          input: { formID, answer },
        },
        { sessionID },
      )
      if (token === selectionToken && container.state.activeSessionID === sessionID) settleRequest(formID, outcome)
    },
    cancelForm: async (formID) => {
      const sessionID = container.state.activeSessionID
      if (sessionID === undefined || !ownsPendingForm(formID, sessionID)) return
      const token = selectionToken
      const outcome = await request({ id: `form_cancel_${formID}_${now()}`, kind: "form", label: "Cancel form", state: "sending", sessionID, operation: "session.form.cancel", input: { formID } }, { sessionID })
      if (token === selectionToken && container.state.activeSessionID === sessionID) settleRequest(formID, outcome)
    },
    setAutonomous: (change) => queueSettings(change),
    decideReview: async (itemID, decision) => {
      const sessionID = container.state.activeSessionID
      const owner = transport
      const token = selectionToken
      const item = container.state.view?.id === sessionID ? container.state.view?.review?.items.find((entry) => entry.itemID === itemID) : undefined
      if (sessionID === undefined || owner === undefined || item === undefined || item.kind !== decision.kind) return false
      const id = `review_${itemID}`
      if (container.state.mutations.some((mutation) => mutation.id === id && mutation.state === "sending")) return false
      const outcome = await request({ id, kind: "review", label: "Review decision", state: "sending", sessionID, operation: "session.review.decide", input: { itemID, decision } }, { sessionID })
      if (token === selectionToken && isCurrentConnection(owner) && container.state.activeSessionID === sessionID) void loadReview(owner, sessionID, token)
      return outcome.status === "ok"
    },
    reloadReview: async () => {
      const sessionID = container.state.activeSessionID
      if (sessionID !== undefined && transport !== undefined) await Promise.all([
        loadReview(transport, sessionID, selectionToken),
        loadFamilyRequests(transport, sessionID, selectionToken),
        reloadForms(transport, sessionID, selectionToken, 0, undefined),
      ])
    },
    setNotificationFilter: (filter, projectID) => {
      const next = normalizeFilter(filter)
      const saved = projectID === undefined ? writeFilter(storage, next) : writeProjectFilter(storage, projectID, next)
      setState(projectID === undefined ? { notificationFilter: next } : { projectNotificationFilters: { ...container.state.projectNotificationFilters, [projectID]: next } })
      if (next.scope !== "all") ensureMasters()
      return saved
    },
    reloadNotificationFilter: () => setState({ notificationFilter: readFilter(storage), projectNotificationFilters: readProjectFilters(storage) }),
    externalAllowed,
    setExecution: (execution) => queueSettings({ execution }),
    setDefer: (defer) => queueSettings({ defer }),
    setGoal: async (text) => {
      const sessionID = container.state.activeSessionID
      if (sessionID === undefined) return false
      if (goalsInFlight.has(sessionID)) {
        setState({ notice: "A goal is already being set for this Session." })
        return false
      }
      const submission = Symbol()
      goalsInFlight.set(sessionID, submission)
      void applyGoal(sessionID, text).finally(() => {
        if (goalsInFlight.get(sessionID) === submission) goalsInFlight.delete(sessionID)
      })
      return true
    },
    stopGoal: async () => {
      const sessionID = container.state.activeSessionID
      if (sessionID === undefined) return
      const revision = container.state.view?.autonomy?.revision
      const outcome = await request(
        {
          id: `goal_stop_${now()}`,
          kind: "goal",
          label: "Stop goal",
          state: "sending",
          sessionID,
          operation: "session.autonomy.set",
          input: { goal: null, ...(revision === undefined ? {} : { expectedRevision: revision }) },
        },
        { sessionID },
      )
      applyAutonomyResponse(outcome, sessionID)
    },
    setAutonomy: (autonomy) => {
      const view = container.state.view
      if (!view) return
      setState({ view: { ...view, autonomy } })
    },
    dispose: () => {
      selectionReads.abort()
      foregroundStream = undefined
      stoppedRuns.clear()
      cancelCatalogRetries()
      cancelOpenRootReconcile()
      cancelSnapshotWork()
      endOfflineEpisode()
      stopAwaitingMachine()
      interactionWatching = false
      syncInteraction()
      cancelSessionsFrameWindow?.()
      cancelSessionsFrameWindow = undefined
      sessionsFrameQueued = false
      resetCapturedRefresh()
      stopFormRead()
      resetTaskCosts()
      resetSessionUsage()
      clearPendingLatency()
      latency.dispose()
      goalsInFlight.clear()
      submittedGoals.clear()
      const abandoned = new Set(sends.keys())
      sends.forEach((progress) => progress.cancelRetry?.())
      sends.clear()
      clearImageSources()
      oversizedReads.forEach((controller) => controller.abort())
      oversizedReads.clear()
      cancelUpload("Attachment upload was cancelled by workspace disposal. Files were not sent.")
      clearCatalogs()
      endQueries(currentScope())
      teamWatching = false
      stopTeamReads()
      activityWatching = false
      pageDocument()?.removeEventListener("visibilitychange", officeVisibility)
      sealed = undefined
      cancelSearch?.()
      discardBatch()
      cancelStatusReload?.()
      cancelStatusReload = undefined
      sessionPages = []
      clearSubscriptionResubscribe()
      resetSubscriptionLossRetries(transport)
      clearLifecycleChecks()
      transport?.close(1000, "disposed")
      transport = undefined
      subscribedSessionID = undefined
      setState({ drafts: {}, justSent: undefined, queuedPromptDrafts: {}, promptDraftFocus: undefined, sessionCreation: undefined,
        confirmedModelSwitches: {},
        mutations: container.state.mutations.filter((mutation) => !isGoalSetting(mutation) && !abandoned.has(mutation.id)),
        mutationToasts: (container.state.mutationToasts ?? []).filter((toast) => !abandoned.has(toast.id) && !container.state.mutations.some((mutation) => isGoalSetting(mutation) && mutation.id === toast.id)),
        team: undefined, familyActivity: undefined, teamCues: [] })
      endAlerts(false, false)
      subscriptions.forEach((subscription) => subscription.unsubscribe())
      subscriptions.clear()
    },
  }

  /**
   * Drops a request row once its reply settled. The agent also publishes a reply
   * event; removing locally keeps the row from accepting a second answer while
   * that event is in flight.
   */
  const ownsPendingForm = (formID: string, sessionID: string) => {
    if (container.state.mutations.some(entry => entry.kind === "form" && entry.sessionID === sessionID && entry.input.formID === formID && entry.state !== "failed")) return false
    if (container.state.view?.id === sessionID && container.state.view.requests.some((request) => request.kind === "form" && request.id === formID && request.form.sessionID === sessionID)) return true
    setState({ notice: "This form is no longer pending or belongs to another session." })
    return false
  }

  const guardrailOperations = { cancel: "session.guardrail.request.cancel", retry: "session.guardrail.request.retry" } as const
  const sendGuardrail = async (id: string, action: "once" | "always" | "reject" | "cancel" | "retry") => {
    const sessionID = container.state.activeSessionID
    if (sessionID === undefined) return
    const pending = container.state.view?.id === sessionID ? container.state.view.requests.find((entry) => entry.kind === "guardrail" && entry.id === id) : undefined
    if (pending?.kind !== "guardrail" || !canReplyToRequest(pending, sessionID)) {
      setState({ notice: "This review is no longer pending in the selected Session's family. Reload before replying." })
      return
    }
    if ((action === "once" || action === "always") && !guardrailContextAvailable(pending)) {
      setState({ notice: "This review has no concrete targets or command to inspect. Deny it or reload before allowing it." })
      return
    }
    if (container.state.mutations.some((entry) => entry.kind === "guardrail" && entry.input.requestID === id && entry.state === "sending")) return
    const token = selectionToken
    const owner = transport
    const recovery = action === "cancel" || action === "retry"
    const mutationID = `guardrail_${id}_${action}`
    const outcome = await request(
      {
        id: mutationID,
        kind: "guardrail",
        label: `Guardrail ${action}`,
        state: "sending",
        sessionID,
        operation: recovery ? guardrailOperations[action] : "session.guardrail.request.reply",
        input: recovery ? { requestID: id } : { requestID: id, reply: action },
      },
      { sessionID },
    )
    if (token !== selectionToken || container.state.activeSessionID !== sessionID || owner === undefined || !isCurrentConnection(owner)) return
    const view = container.state.view
    if (view === undefined) return
    if (outcome.status === "failed" && outcome.error.code === "not_found") {
      setState({
        view: replaceRequests(view, view.requests.filter((entry) => entry.id !== id)),
        mutations: container.state.mutations.filter((entry) => entry.id !== mutationID),
        notice: "This review is no longer pending. Nothing was approved.",
      })
      return
    }
    if (outcome.status !== "ok" || action === "retry") return
    if (action === "cancel") {
      setState({ view: applySessionEvent(view, { type: "guardrail.cancelled", data: { requestID: id, reason: "cancelled" } }, now()) })
      return
    }
    settleRequest(id, outcome)
  }

  const settleRequest = (requestID: string, outcome: RemoteRequestOutcome) => {
    if (outcome.status !== "ok") return
    const view = container.state.view
    if (view === undefined) return
    setState({ view: replaceRequests(view, view.requests.filter((request) => request.id !== requestID)) })
  }

  function reconcileGoalDraft(sessionID: string, request: SessionAutonomyView["goalRequest"]) {
    const submitted = submittedGoals.get(sessionID)
    if (!submitted || !request || request.generation < submitted.generation) return
    if (request.generation === submitted.generation && request.text === submitted.text) {
      if (request.status !== "failed") retireUnconfirmedGoal(sessionID, submitted.text)
      if (request.status === "accepted" || request.status === "generating") return
      if (request.status === "failed" && request.failure !== "superseded" && !(container.state.drafts[sessionID] ?? "").length)
        setState({ drafts: { ...container.state.drafts, [sessionID]: `/goal ${submitted.text}` } })
    }
    submittedGoals.delete(sessionID)
  }

  function retireUnconfirmedGoal(sessionID: string, text: string) {
    const retired = new Set(container.state.mutations.filter((mutation) =>
      isGoalSetting(mutation) && mutation.sessionID === sessionID && mutation.state !== "sending").map((mutation) => mutation.id))
    if (retired.size === 0) return
    const drafts = container.state.drafts
    setState({
      mutations: container.state.mutations.filter((mutation) => !retired.has(mutation.id)),
      mutationToasts: (container.state.mutationToasts ?? []).filter((toast) => !retired.has(toast.id)),
      ...(drafts[sessionID] === `/goal ${text}` ? { drafts: { ...drafts, [sessionID]: "" } } : {}),
    })
  }

  const applyAutonomyResponse = (outcome: RemoteRequestOutcome, sessionID: string) => {
    if (outcome.status !== "ok") return
    const autonomy = readAutonomyFromResponse(outcome.value)
    if (autonomy === undefined) return
    const view = container.state.view
    // The response belongs to the session that asked. A selection that replaced it
    // owns the view now and must not take this autonomy.
    if (view === undefined || view.id !== sessionID) return
    if ((autonomy.revision ?? -1) < (view.autonomy?.revision ?? -1)) return
    setState({ view: { ...view, autonomy }, notice: undefined })
    reconcileGoalDraft(sessionID, autonomy.goalRequest)
  }

  type SettingsPatch = Partial<AutonomyModes> & { readonly execution?: ExecutionMode; readonly defer?: boolean }
  type SettingsBatch = { readonly id: string; patch: SettingsPatch; readonly completion: ReturnType<typeof Promise.withResolvers<boolean>> }
  type SettingsLane = { readonly token: number; readonly owner: RemoteTransport; readonly active: Set<string>; readonly pending: Map<string, SettingsBatch> }
  const settings = new Map<string, SettingsLane>()
  let settingsSequence = 0

  const queueSettings = async (patch: SettingsPatch) => {
    const sessionID = container.state.activeSessionID
    const owner = transport
    const token = selectionToken
    if (sessionID === undefined || owner === undefined || Object.keys(patch).length === 0) return false
    const mutation = (id: string, input: SettingsPatch): PendingMutation => ({
      id, kind: "autonomy", state: "sending", sessionID, operation: "session.autonomy.set", input,
      label: input.execution !== undefined ? (input.execution === "full_access" ? "Full Access" : "Sandboxed")
        : input.defer !== undefined ? (input.defer ? "Enable defer" : "Disable defer") : "Autonomous",
    })
    const nextID = () => `autonomy_settings_${++settingsSequence}`
    const discard = (id: string) => setState({ mutations: container.state.mutations.filter(item => item.id !== id) })
    const kind = "execution" in patch ? "execution" : "defer" in patch ? "defer" : "modes"
    const previous = settings.get(sessionID)
    const lane: SettingsLane = previous?.token === token && previous.owner === owner
      ? previous : { token, owner, active: new Set(), pending: new Map() }
    settings.set(sessionID, lane)
    if (lane.active.has(kind) || lane.pending.size > 0) {
      const next = lane.pending.get(kind) ?? { id: nextID(), patch: {}, completion: Promise.withResolvers<boolean>() }
      lane.pending.set(kind, next)
      next.patch = { ...next.patch, ...patch }
      setState({ mutations: [...container.state.mutations.filter(item => item.id !== next.id), mutation(next.id, next.patch)] })
      const applied = await next.completion.promise
      return applied && Object.entries(patch).every(([field, value]) => Reflect.get(next.patch, field) === value)
    }
    const send = async (input: SettingsPatch, id = nextID()): Promise<boolean> => {
      const current = () => token === selectionToken && isCurrentConnection(owner) && container.state.activeSessionID === sessionID
      if (!current()) { discard(id); return false }
      const earlier = container.state.mutations.filter((mutation) => mutation.sessionID === sessionID &&
        mutation.kind === "autonomy" && mutation.operation === "session.autonomy.set" && mutation.state !== "sending" &&
        Object.keys(input).some((key) => key in mutation.input))
      setState({
        mutations: container.state.mutations.filter((mutation) => !earlier.includes(mutation)),
        mutationToasts: (container.state.mutationToasts ?? []).filter((toast) => !earlier.some((mutation) => mutation.id === toast.id)),
      })
      const outcome = await request(mutation(id, input), { sessionID })
      if (!current()) return false
      applyAutonomyResponse(outcome, sessionID)
      if (outcome.status === "unknown") void refreshAutonomy(owner, sessionID, token)
      if (outcome.status !== "ok") return false
      const scope = currentScope()
      if (input.defer !== undefined && scope !== undefined) void queryClient.invalidateQueries({ queryKey: remoteKeys.keepAwake(scope) }, { cancelRefetch: false })
      return true
    }
    const drain = (settled: string) => {
      lane.active.delete(settled)
      for (const [key, batch] of lane.pending) {
        if (lane.active.has(key)) return
        lane.pending.delete(key)
        lane.active.add(key)
        void send(batch.patch, batch.id).then(batch.completion.resolve, () => {
          discard(batch.id)
          batch.completion.resolve(false)
        }).finally(() => drain(key))
      }
      if (lane.active.size === 0 && settings.get(sessionID) === lane) settings.delete(sessionID)
    }
    lane.active.add(kind)
    return send(patch).finally(() => drain(kind))
  }

  const goalRequests = (sessionID: string) => container.state.mutations.filter((mutation) =>
    isGoalSetting(mutation) && mutation.sessionID === sessionID)

  const refreshAutonomy = async (owner: RemoteTransport, sessionID: string, token: number) => {
    const read = await owner.request("session.autonomy.get", { sessionID })
    if (token !== selectionToken || container.state.activeSessionID !== sessionID || !isCurrentConnection(owner) || read.status !== "ok") return
    applyAutonomyResponse(read, sessionID)
  }

  const applyGoal = async (sessionID: string, text: string) => {
    const token = selectionToken
    const owner = transport
    const deviceID = container.state.activeDeviceID
    const previous = container.state.view?.autonomy?.goalRequest
    const same = previous?.text === text && (previous.status === "accepted" || previous.status === "generating" ||
      previous.status === "active" && container.state.view?.autonomy?.goal?.status === "active")
    const generation = same ? previous.generation : (previous?.generation ?? 0) + 1
    submittedGoals.set(sessionID, { generation, text })
    const id = `goal_${crypto.randomUUID()}`
    setState({ mutations: container.state.mutations.filter((mutation) => !goalRequests(sessionID).includes(mutation)) })
    const outcome = await request(
      {
        id,
        kind: "goal",
        label: "Set goal",
        state: "sending",
        sessionID,
        operation: "session.autonomy.set",
        input: { goal: text, generation },
      },
      { sessionID },
    )
    if (owner !== transport || container.state.activeDeviceID !== deviceID) return
    applyAutonomyResponse(outcome, sessionID)
    const lost = outcome.status === "unknown" || outcome.status === "failed" && outcome.error.code === "outcome_unknown"
    if (lost) {
      if (outcome.status === "failed") finishMutation(id, "unknown", outcome.error.message)
      if (owner !== undefined) await refreshAutonomy(owner, sessionID, token)
      if (owner !== undefined && token === selectionToken && container.state.activeSessionID === sessionID && isCurrentConnection(owner) && container.state.mutations.some((mutation) => mutation.id === id))
        finishMutation(id, "unknown", "The goal request was not confirmed. Check the Session goal before retrying.")
    }
    if (owner !== transport || container.state.activeDeviceID !== deviceID) return
    const reported = container.state.view?.id === sessionID ? container.state.view.autonomy?.goalRequest : undefined
    if (lost && reported?.generation === generation && reported.text === text && reported.status !== "failed") {
      retireUnconfirmedGoal(sessionID, text)
      return
    }
    const unconfirmed = outcome.status !== "ok" && container.state.mutations.some((mutation) => mutation.id === id)
    if (!unconfirmed || (container.state.drafts[sessionID] ?? "") !== "") return
    setState({ drafts: { ...container.state.drafts, [sessionID]: `/goal ${text}` } })
  }

  return api

  async function reloadAfterReconnect(owner: RemoteTransport) {
    // A device switch during the reload leaves a different connection owning the
    // store, so this one must not resubscribe, reload, or report again.
    if (!isCurrentConnection(owner)) return
    capturedUnsupported = false
    const scope = currentScope()
    if (scope !== undefined) {
      void queryClient.invalidateQueries({ queryKey: swarmLedgerKey(scope), exact: true })
      void queryClient.invalidateQueries({ queryKey: [...remoteKeys.scope(scope), "swarm-board"] })
      void queryClient.invalidateQueries({ queryKey: remoteKeys.projectContinuities(scope) }, { cancelRefetch: false })
    }
    if (container.state.activeSessionID === undefined) {
      setState({ notice: "Reconnected.", noticeKind: "recovery" })
      return
    }
    await recoverLive(owner, "reconnect")
  }

  /**
   * A recovery signal on the connection (the machine's status or inventory frame, which the relay forwards
   * when the machine's agent returns) resumes a selected Session that is waiting to recover. A refusal that
   * names the Session itself waits for an inventory change.
   */
  function resumeLive(owner: RemoteTransport, signal: "status" | "inventory") {
    const live = container.state.live
    if (!isCurrentConnection(owner) || owner.status().kind !== "open" || live === undefined ||
      live.sessionID !== container.state.activeSessionID || subscribedSessionID === live.sessionID) return
    if (live.status === "recovering" || signal === "inventory" && live.status === "unavailable") void recoverLive(owner, "interrupted")
  }

  /**
   * Runs one subscription attempt for the selected Session per connection and selection. A request that
   * arrives while the attempt is still subscribing asks for one more attempt if that one is refused, so an
   * agent that returns mid-attempt is not missed and a burst of signals sends one subscription. Once the
   * attempt holds a stream, a new request means that stream ended, so a fresh attempt starts at once.
   */
  function recoverLive(owner: RemoteTransport, mode: LiveRecoveryMode): Promise<void> {
    const connection = ownedSubscriptions.get(owner)
    const token = selectionToken
    const sessionID = container.state.activeSessionID
    if (sessionID === undefined || connection === undefined) return Promise.resolve()
    const current = liveRecovery
    if (current !== undefined && current.connection === connection && current.token === token && !current.subscribed) {
      current.again = true
      current.mode = mode
      return current.run
    }
    const attempt: LiveRecovery = { connection, token, mode, again: false, subscribed: false, run: Promise.resolve() }
    liveRecovery = attempt
    const owns = () => isCurrentConnection(owner) && ownedSubscriptions.get(owner) === connection && selectionToken === token
    attempt.run = (async () => {
      for (;;) {
        attempt.again = false
        const result = await resumeSession(owner, sessionID, attempt.mode, () => { attempt.subscribed = true })
        if (result !== "refused" || !attempt.again || !owns()) return
      }
    })().finally(() => { if (liveRecovery === attempt) liveRecovery = undefined })
    return attempt.run
  }

  async function resumeSession(owner: RemoteTransport, sessionID: string, mode: LiveRecoveryMode, onSubscribed: () => void): Promise<"refused" | "settled"> {
    const token = selectionToken
    const socketSubscriptions = ownedSubscriptions.get(owner)
    if (!socketSubscriptions) return "settled"
    const reconciliation = { token }
    reconcilingSession = reconciliation
    const ownsSocket = () => isCurrentConnection(owner) && ownedSubscriptions.get(owner) === socketSubscriptions
    const ownsSelection = () => ownsSocket() && token === selectionToken && container.state.activeSessionID === sessionID
    try {
    const resubscribed = await owner.request("event.subscribe", { sessionID })
    const id = subscriptionID(resubscribed)
    if (!ownsSelection()) {
      // A superseded reload registered a subscription this store no longer shows, so
      // release exactly what this connection just registered.
      if (id && ownsSocket()) void owner.request("event.unsubscribe", { sessionID, input: { subscription_id: id } })
      return "settled"
    }
    if (!id) {
      subscribedSessionID = undefined
      syncInteraction()
      if (resubscribed.status !== "ok") {
        const refused = refusedLive(sessionID, refusalCause("subscribe", resubscribed))
        setState({ live: refused, notice: undefined, ...refusalNotice(refused) })
      }
      return "refused"
    }
    // The fresh admission belongs to this socket and selection.
    registerSubscription(owner, sessionID, id)
    onSubscribed()
    subscribedSessionID = sessionID
    interactionToken = token
    selectionReadyToken = token
    if (selectionFailedToken === token) {
      selectionFailedToken = undefined
      // The first open was refused, so the family view never loaded; it loads with the recovered stream.
      if (teamWatching && container.state.team?.status === "error") void loadTeam(owner, token, container.state.team.rootID)
    }
    syncInteraction()
    setState({ live: liveOf(sessionID, "live") })
    compactionAttemptedToken = undefined
    const previous = container.state.view?.id === sessionID ? container.state.view : undefined
    const stream: LiveStream = { owner, sessionID, token, subscriptions: socketSubscriptions, id }
    const reloaded = await reloadSnapshot(stream)
    if (!ownsStream(stream)) return "settled"
    const missedAfter = reloaded === "applied" && previous?.sourceEpoch !== undefined && previous.sourceEpoch === container.state.view?.sourceEpoch
      ? previous.watermark : undefined
    await Promise.all([loadSessionReads(sessionID, token), loadPendingInputs(owner, sessionID, token),
      ...(missedAfter === undefined ? [] : [reconcileLogAfter(stream, missedAfter)])])
    if (!ownsStream(stream)) return "settled"
    if (reconcilingSession === reconciliation) reconcilingSession = undefined
    void loadCapturedChanges(owner, sessionID, token)
    void loadReview(owner, sessionID, token)
    resumeSends()
    if (mode === "transfer-limit") {
      if (reloaded === "applied") resetSubscriptionLossRetries(owner, sessionID)
      setState({
        notice: reloaded === "applied"
          ? "A live event exceeded the transfer limit and could not be replayed. Live updates resumed from the session snapshot."
          : "A live event exceeded the transfer limit. Live updates resumed, but the session snapshot could not be refreshed.",
      })
      return "settled"
    }
    if (mode === "catch-up") {
      setState(reloaded === "applied"
        ? { notice: "Caught up with live updates.", noticeKind: "recovery" }
        : { notice: "Live updates resumed, but session history could not be refreshed." })
      return "settled"
    }
    if (mode === "interrupted") {
      if (reloaded === "applied") resetSubscriptionLossRetries(owner, sessionID)
      setState({
        notice:
          reloaded === "applied"
            ? "Live updates were interrupted and have resumed. Streamed text may be missing parts until the final output arrives."
            : "Live updates have resumed after an interruption. Session history could not be refreshed.",
      })
      return "settled"
    }
    if (reloaded === "applied") {
      resetSubscriptionLossRetries(owner, sessionID)
      setState({ notice: "Reconnected. Session history reloaded read-only.", noticeKind: "recovery" })
      return "settled"
    }
    const remaining = container.state.noticeKind === "recovery" ? undefined : container.state.notice
    setState(remaining === undefined
      ? { notice: "Reconnected. The connection is live again.", noticeKind: "recovery" }
      : { notice: `Reconnected. ${remaining}` })
    return "settled"
    } finally {
      if (reconcilingSession === reconciliation) reconcilingSession = undefined
    }
  }

}

export function notificationSessionTitle(state: {
  readonly sessions: readonly { readonly id: string; readonly title: string }[]
  readonly carouselSessions?: readonly { readonly id: string; readonly title: string }[]
  readonly selectedSessionInfo?: { readonly id: string; readonly title: string }
}, sessionID: string): string | undefined {
  return state.sessions.find((row) => row.id === sessionID)?.title ?? state.carouselSessions?.find((row) => row.id === sessionID)?.title ??
    (state.selectedSessionInfo?.id === sessionID ? state.selectedSessionInfo.title : undefined)
}

export const selectedConnectorWorkspace = (state: Pick<RemoteStoreState, "selectedSessionInfo" | "selectedWorkspaceID" | "sessionGroups">, fallback?: string): string | undefined => {
  const session = state.selectedSessionInfo
  if (session?.directory === undefined) return state.selectedWorkspaceID ?? fallback
  return state.sessionGroups.find((group) => group.projectID === session.projectID && group.directory === session.directory && group.workspaceID === session.workspaceID)?.id
}

export function readSessionInfo(value: unknown, options: { readonly running?: boolean; readonly attention?: boolean; readonly failed?: boolean; readonly lost?: boolean } = {}): SessionInfoView | undefined {
  if (typeof value !== "object" || value === null) return undefined
  const record = value as Record<string, unknown>
  const id = typeof record.id === "string" && record.id.length > 0 ? record.id : undefined
  if (id === undefined) return undefined
  const time = typeof record.time === "object" && record.time !== null ? (record.time as Record<string, unknown>) : {}
  const location = typeof record.location === "object" && record.location !== null
    ? record.location as Record<string, unknown>
    : {}
  const model = readModelRef(record.model)
  return {
    id,
    ...(record.scope === undefined ? { scope: "bound" as const } : record.scope === "bound" || record.scope === "standalone" ? { scope: record.scope } : {}),
    ...(typeof record.parentID === "string" && record.parentID.length > 0 ? { parentID: record.parentID } : {}),
    title: typeof record.title === "string" && record.title.length > 0 ? record.title : id,
    ...(typeof record.projectID === "string" && record.projectID.length > 0 ? { projectID: record.projectID } : {}),
    ...(typeof location.directory === "string" && location.directory.length > 0 ? { directory: location.directory } : {}),
    ...(typeof location.workspaceID === "string" && location.workspaceID.length > 0 ? { workspaceID: location.workspaceID } : {}),
    ...(typeof record.agent === "string" ? { agent: record.agent } : {}),
    ...(model === undefined ? {} : { model, modelLabel: modelLabel(model) }),
    updatedAt: typeof time.updated === "number" ? time.updated : 0,
    ...(typeof time.active === "number" && Number.isFinite(time.active) ? { activeAt: time.active } : {}),
    archived: typeof time.archived === "number" || typeof time.removed === "number",
    ...(typeof time.removed === "number" && Number.isFinite(time.removed) ? { removed: true, removedAt: time.removed } : {}),
    ...(typeof time.pinned === "number" ? { pinnedAt: time.pinned } : {}),
    ...(record.origin === "dots-executor" || record.origin === "dots-unattributed" ? { origin: record.origin } : {}),
    ...(options.running === undefined ? {} : { running: options.running }),
    ...(options.attention === undefined ? {} : { attention: options.attention }),
    ...(options.failed === undefined ? {} : { failed: options.failed }),
    ...(options.lost === undefined ? {} : { lost: options.lost }),
  }
}

function readTeamEconomics(value: unknown): (Pick<TeamTaskView, "sessionID" | "cacheHitRatio" | "cacheRead" | "cacheWrite" | "contextTotal" | "contextLimit" | "cost" | "tokens">) | undefined {
  if (typeof value !== "object" || value === null) return undefined
  const sessionID = Reflect.get(value, "sessionID")
  if (typeof sessionID !== "string") return undefined
  const cacheHitRatio = Reflect.get(value, "cacheHitRatio")
  const cacheRead = Reflect.get(value, "cacheRead")
  const cacheWrite = Reflect.get(value, "cacheWrite")
  const contextTotal = Reflect.get(value, "contextTotal")
  const contextLimit = Reflect.get(value, "contextLimit")
  const cost = Reflect.get(value, "cost")
  const tokenUsage = Reflect.get(value, "tokens")
  const cache = typeof tokenUsage === "object" && tokenUsage !== null ? Reflect.get(tokenUsage, "cache") : undefined
  const tokens = typeof tokenUsage === "object" && tokenUsage !== null && typeof cache === "object" && cache !== null
    ? ["input", "output", "reasoning"].map((key) => Reflect.get(tokenUsage, key)).concat([Reflect.get(cache, "read"), Reflect.get(cache, "write")]) : []
  return { sessionID,
    ...(typeof cacheHitRatio === "number" && cacheHitRatio >= 0 && cacheHitRatio <= 1 ? { cacheHitRatio } : {}),
    ...(typeof cacheRead === "number" && cacheRead >= 0 ? { cacheRead } : {}),
    ...(typeof cacheWrite === "number" && cacheWrite >= 0 ? { cacheWrite } : {}),
    ...(typeof contextTotal === "number" && contextTotal >= 0 ? { contextTotal } : {}),
    ...(typeof contextLimit === "number" && contextLimit >= 0 ? { contextLimit } : {}),
    ...(typeof cost === "number" && Number.isFinite(cost) && cost >= 0 ? { cost } : {}),
    ...(tokens.length === 5 && tokens.every((count) => typeof count === "number" && Number.isFinite(count) && count >= 0) ? { tokens: tokens.reduce((total, count) => total + count, 0) } : {}),
  }
}

function retainedEconomics(task: TeamTaskView | undefined): Pick<TeamTaskView, "cacheHitRatio" | "cacheRead" | "cacheWrite" | "contextTotal" | "contextLimit" | "cost" | "tokens" | "accounting" | "accountingUnavailable"> {
  if (task === undefined) return {}
  return {
    ...(task.accounting === undefined ? {} : { accounting: task.accounting }),
    ...(task.accountingUnavailable === undefined ? {} : { accountingUnavailable: task.accountingUnavailable }),
    ...(task.cacheHitRatio === undefined ? {} : { cacheHitRatio: task.cacheHitRatio }),
    ...(task.cacheRead === undefined ? {} : { cacheRead: task.cacheRead }),
    ...(task.cacheWrite === undefined ? {} : { cacheWrite: task.cacheWrite }),
    ...(task.contextTotal === undefined ? {} : { contextTotal: task.contextTotal }),
    ...(task.contextLimit === undefined ? {} : { contextLimit: task.contextLimit }),
    ...(task.cost === undefined ? {} : { cost: task.cost }),
    ...(task.tokens === undefined ? {} : { tokens: task.tokens }),
  }
}

function readTeamSideChat(value: unknown): TeamView["sideChats"][number] | undefined {
  if (typeof value !== "object" || value === null) return undefined
  const id = Reflect.get(value, "id")
  const title = Reflect.get(value, "title")
  const updatedAt = Reflect.get(value, "updatedAt")
  if (typeof id !== "string" || typeof title !== "string" || typeof updatedAt !== "number" || !Number.isFinite(updatedAt)) return undefined
  return { id, title, updatedAt }
}

export function parseSessionStatus(payload: unknown): RemoteStoreState["sessionStatus"] {
  if (typeof payload !== "object" || payload === null) return undefined
  const body = Reflect.get(payload, "data") ?? payload
  if (typeof body !== "object" || body === null) return undefined
  const running = Reflect.get(body, "running")
  const attention = Reflect.get(body, "attention")
  const outstanding = Reflect.get(body, "outstanding")
  const failed = Reflect.get(body, "failed")
  const lost = Reflect.get(body, "lost")
  if (!Array.isArray(running) || !running.every((id) => typeof id === "string" && id.startsWith("ses_")) ||
    !Array.isArray(attention) || !attention.every((id) => typeof id === "string" && id.startsWith("ses_")) ||
    (outstanding !== undefined && (!Array.isArray(outstanding) || !outstanding.every((id) => typeof id === "string" && id.startsWith("ses_")))) ||
    (failed !== undefined && (!Array.isArray(failed) || !failed.every((id) => typeof id === "string" && id.startsWith("ses_")))) ||
    (lost !== undefined && (!Array.isArray(lost) || !lost.every((id) => typeof id === "string" && id.startsWith("ses_"))))) return undefined
  return { running: new Set(running), attention: new Set(attention), outstanding: new Set(outstanding ?? []), failed: new Set(failed ?? []), lost: new Set(lost ?? []) }
}

function validTelemetryConsent(value: unknown): value is RemoteTelemetryConsent {
  return typeof value === "object" && value !== null && !Array.isArray(value) &&
    Object.keys(value).length === 3 && typeof Reflect.get(value, "enabled") === "boolean" &&
    Reflect.get(value, "noticeVersion") === 1 && typeof Reflect.get(value, "decidedAt") === "number" &&
    Number.isSafeInteger(Reflect.get(value, "decidedAt")) && Reflect.get(value, "decidedAt") >= 0
}

function validTelemetryConsentState(value: unknown): value is RemoteTelemetryConsentState {
  return typeof value === "object" && value !== null && !Array.isArray(value) && Reflect.get(value, "noticeVersion") === 1 &&
    (Object.keys(value).length === 1 && Reflect.get(value, "consent") === undefined ||
      Object.keys(value).length === 2 && validTelemetryConsent(Reflect.get(value, "consent")))
}

function readAutonomyFromResponse(value: unknown): SessionAutonomyView | undefined {
  return readAutonomy(value)
}

function teamActionFailure(outcome: Exclude<RemoteRequestOutcome, { status: "ok" }>, label: string): { readonly status: "failed" | "unknown"; readonly message: string } {
  if (outcome.status === "failed" && outcome.error.code === "unknown_operation") return { status: "failed", message: "Update YCoding on this machine to use Team controls." }
  return { status: outcome.status === "unknown" ? "unknown" : "failed", message: describeOutcome(outcome, label) }
}

function sessionActionFailure(outcome: Exclude<RemoteRequestOutcome, { status: "ok" }>, label: string): { readonly status: "failed" | "unknown"; readonly message: string } {
  if (outcome.status === "failed" && outcome.error.code === "unknown_operation") return { status: "failed", message: "Update YCoding on this machine to manage Sessions." }
  return { status: outcome.status === "unknown" ? "unknown" : "failed", message: describeOutcome(outcome, label) }
}

function defaultMessageID(): string {
  return `msg_${crypto.randomUUID().replaceAll("-", "")}`
}

function mutationText(mutation: PendingMutation) {
  if (mutation.kind !== "command") return typeof mutation.input.text === "string" ? mutation.input.text : undefined
  if (typeof mutation.input.command !== "string") return undefined
  return `/${mutation.input.command}${typeof mutation.input.arguments === "string" && mutation.input.arguments ? ` ${mutation.input.arguments}` : ""}`
}

function predictionUnavailable(value: unknown) {
  return typeof value === "object" && value !== null && "status" in value && value.status === "unavailable"
}

function generatedPromptText(value: unknown) {
  return typeof value === "object" && value !== null && "status" in value && value.status === "generated" && "text" in value && typeof value.text === "string" ? value.text : undefined
}
