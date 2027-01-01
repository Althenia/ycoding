export type JsonValue = null | boolean | number | string | Array<JsonValue> | { [key: string]: JsonValue }

export type ModelProfileName = string

export type FormWhen = { key: string; op: "eq" | "neq"; value: string | number | boolean }

export type FormOption = { value: string; label: string; description?: string }

export type FormExternalField = { key: string; type: "external"; url: string; title?: string; description?: string }

export type CoordinationEscalationReason = { sessionID: string; reason: string }

export type FormValue = string | number | boolean | ReadonlyArray<string>

export type McpEventsPrincipal = { ownerID: string; deviceID: string; clientID: string; grantID: string; epoch: string }

export type FormNativeReplySource = {
  kind: "dots-native"
  profile: string
  credentialID: string
  accountID: string
  accountGeneration: number
  environmentID: string
  connectionID: string
  clientID: string
  streamID: string
  rootSessionID: string
  accessRevision: number
  requestID: string
}

export type FormDelegatedReplySource = {
  kind: "dots-delegation"
  anchorSessionID: string
  delegationID: string
  revision: number
  exchangeID: string
}

export type FormMetadata = { [x: string]: JsonValue }

export type FormOptionGrade = { choice: string; confidence: number; evidence: string }

export type CoordinationGroupID = string

export type CoordinationRequestKind = "question" | "permission" | "review"

export type InteractionGeneration = string

export type CoordinationTaskResult = { messageID?: string; summary?: string }

export type CoordinationOutcome = {
  workID: string
  kind: string
  objective: string
  acceptance: string
  priority: number
  revision: number
  state: string
  occurrence: number
  taskID?: string
  sessionID?: string
  ownerSessionID?: string
  evidence?: string
  nextDueAt?: number
  dependsOnTaskIDs: readonly string[]
}

export type CoordinationWorker = {
  sessionID: string
  ownerSessionID?: string
  state: string
  taskID?: string
  pending: boolean
  uncertain: boolean
  stopped: boolean
  note?: string
}

export type CoordinationDecision = { key: string; value: string; revision: number; workID?: string; supersedes?: number }

export type CoordinationContinuity = {
  groupID: string
  masterSessionID: string
  groupRevision: number
  revision: string
  active: boolean
  changed: boolean
  truncated: boolean
  outcomes: readonly CoordinationOutcome[]
  workers: readonly CoordinationWorker[]
  decisions: readonly CoordinationDecision[]
}

export type CoordinationBoardHandoff = { sessionID: string; fromSessionID?: string; toSessionID?: string; time: number }

export type InteractionPlatform = "chrome" | "macos"

export type InteractionPauseReason =
  | "foreground_required"
  | "file_chooser"
  | "dialog"
  | "captcha"
  | "sensitive"
  | "user_takeover"
  | "protected"
  | "planner_offline"

export type InteractionStopReason =
  | "stopped"
  | "rejected"
  | "expired"
  | "disconnected"
  | "target_lost"
  | "uncertain"
  | "permission"
  | "shutdown"

export type InteractionControlMode = "background" | "attended" | "show_me"

export type InteractionTaskOutcome = "offered" | "dispatched" | "verified" | "unverified" | "uncertain" | "failed"

export type InteractionTask = {
  intent: number
  step?: string
  outcome?: InteractionTaskOutcome
  summary?: string
  anchor?: { messageID: string; agent?: string }
  pendingDecisions: number
}

export type InteractionLive = { control?: InteractionControlMode; machine?: string; task?: InteractionTask }

export type InteractionFrame = { mimeType: "image/png" | "image/jpeg"; base64: string; width: number; height: number }

export type ModelRef = { id: string; providerID: string; variant?: string; profile?: ModelProfileName }

export type FormNumberField = {
  key: string
  title?: string
  description?: string
  required?: boolean
  when?: ReadonlyArray<FormWhen>
  type: "number"
  minimum?: number
  maximum?: number
  default?: number
}

export type FormIntegerField = {
  key: string
  title?: string
  description?: string
  required?: boolean
  when?: ReadonlyArray<FormWhen>
  type: "integer"
  minimum?: number
  maximum?: number
  default?: number
}

export type FormBooleanField = {
  key: string
  title?: string
  description?: string
  required?: boolean
  when?: ReadonlyArray<FormWhen>
  type: "boolean"
  default?: boolean
}

export type FormStringField = {
  key: string
  title?: string
  description?: string
  required?: boolean
  when?: ReadonlyArray<FormWhen>
  type: "string"
  format?: "email" | "uri" | "date" | "date-time"
  minLength?: number
  maxLength?: number
  pattern?: string
  placeholder?: string
  default?: string
  options?: ReadonlyArray<FormOption>
  custom?: boolean
}

export type FormMultiselectField = {
  key: string
  title?: string
  description?: string
  required?: boolean
  when?: ReadonlyArray<FormWhen>
  type: "multiselect"
  options: ReadonlyArray<FormOption>
  minItems?: number
  maxItems?: number
  custom?: boolean
  default?: ReadonlyArray<string>
}

export type CoordinationEscalation = { reasons: Array<CoordinationEscalationReason> }

export type FormAnswer = { [x: string]: FormValue }

export type FormDotsClientReplySource = {
  kind: "dots-client"
  anchorSessionID: string
  bindingID: string
  delegationID: string
  revision: number
  exchangeID: string
  principal: McpEventsPrincipal
}

export type FormFieldAssessment = {
  key: string
  status: "pending" | "assessed" | "unavailable" | "not_assessed"
  reason: string
  grades?: ReadonlyArray<FormOptionGrade>
  recommendation?: ReadonlyArray<string>
  confidence?: number
}

export type CoordinationPendingRequest = {
  kind: CoordinationRequestKind
  requestID: string
  fingerprint: string
  summary: string
  requestSessionID?: string
}

export type CoordinationBoardTask = {
  taskID: string
  title: string
  sessionID: string
  ownerSessionID: string
  dependsOnTaskIDs: Array<string>
  state: "queued" | "blocked" | "running" | "waiting" | "completed" | "failed" | "cancelled"
  result?: CoordinationTaskResult
}

export type NativeInteractionStatus =
  | { state: "unavailable" }
  | { state: "pending"; platform: InteractionPlatform; generation: InteractionGeneration; control?: InteractionControlMode }
  | ({ state: "active"; platform: InteractionPlatform; generation: InteractionGeneration; label: string } & InteractionLive)
  | ({
      state: "paused"
      platform: InteractionPlatform
      generation: InteractionGeneration
      label: string
      reason: InteractionPauseReason
    } & InteractionLive)
  | ({
      state: "stopped"
      platform: InteractionPlatform
      generation: InteractionGeneration
      reason: InteractionStopReason
      cleanup: "pending" | "complete" | "failed"
    } & Omit<InteractionLive, "machine">)

export type CoordinationBoardNode = {
  sessionID: string
  parentSessionID?: string
  role: "master" | "supervisor" | "member" | "subagent"
  title: string
  state:
    | "idle"
    | "starting"
    | "running"
    | "waiting"
    | "paused"
    | "supervising"
    | "cancelling"
    | "cancelled"
    | "completed"
    | "failed"
    | "lost"
  agentID?: string
  model?: ModelRef
}

export type FormField =
  | FormStringField
  | FormNumberField
  | FormIntegerField
  | FormBooleanField
  | FormMultiselectField
  | FormExternalField

export type FormClientReplySource = FormDotsClientReplySource | FormNativeReplySource

export type FormAssessment = {
  mode: "manual" | "approve_for_me" | "auto" | "yolo"
  sourceSessionID: string
  fields: ReadonlyArray<FormFieldAssessment>
}

export type CoordinationBoardReview = { sessionID: string; request: CoordinationPendingRequest }

export type FormFields = [FormField, ...Array<FormField>]

export type FormExternalReplySource = FormDelegatedReplySource | FormClientReplySource

export type CoordinationBoard = {
  groupID: CoordinationGroupID
  nodes: Array<CoordinationBoardNode>
  tasks: Array<CoordinationBoardTask>
  handoffs: Array<CoordinationBoardHandoff>
  reviews: Array<CoordinationBoardReview>
}

export type FormInfo = {
  id: string
  sessionID: string
  title: string
  metadata?: FormMetadata
  fields: FormFields
  coordinationEscalation?: CoordinationEscalation
  assessment?: FormAssessment
}

export type FormReplySource =
  | {
      kind: "coordinator"
      coordinatorSessionID: string
      groupID?: string
      via?: "auto-answer" | "approve-for-me" | "yolo" | "goal" | "coordination"
      confidence?: number
      rationale?: string
    }
  | FormExternalReplySource

export type SessionInteractionRequestInput = {
  readonly sessionID: { readonly sessionID: string }["sessionID"]
  readonly payload:
    | { readonly platform: "macos"; readonly mode?: never; readonly url?: never }
    | { readonly platform: "chrome"; readonly mode?: "tab"; readonly url?: never }
    | { readonly platform: "chrome"; readonly mode: "owned" | "isolated"; readonly url: string }
}
