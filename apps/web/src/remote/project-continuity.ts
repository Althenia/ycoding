import type { ProjectDetail } from "./coordination"
import type { CoordinationContinuity, CoordinationDecision, CoordinationOutcome, CoordinationWorker } from "./presentation/contracts"

export type ContinuityTarget = Pick<ProjectDetail, "id" | "revision" | "active"> & { readonly master: Pick<ProjectDetail["master"], "sessionID"> }

export class ProjectReadError extends Error {
  constructor(message: string, readonly clearsPublication: boolean, readonly requiresRetry = false) { super(message) }
}

const record = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null && !Array.isArray(value)
const text = (value: unknown): value is string => typeof value === "string"
const integer = (value: unknown): value is number => typeof value === "number" && Number.isSafeInteger(value)
const identifier = (value: unknown): value is string => text(value) && value.length > 0
const optional = (value: unknown, accepts: (value: unknown) => boolean) => value === undefined || accepts(value)
const list = <T>(value: unknown, accepts: (item: unknown) => item is T): value is readonly T[] => Array.isArray(value) && value.every(accepts)
const unique = <T>(rows: readonly T[], id: (row: T) => string) => new Set(rows.map(id)).size === rows.length

const outcome = (value: unknown): value is CoordinationOutcome => record(value) && identifier(value.workID) && text(value.kind) && text(value.objective) && text(value.acceptance) && integer(value.priority) && integer(value.revision) && text(value.state) && integer(value.occurrence) && optional(value.taskID, identifier) && optional(value.sessionID, identifier) && optional(value.ownerSessionID, identifier) && optional(value.evidence, text) && optional(value.nextDueAt, integer) && list(value.dependsOnTaskIDs, identifier)
const worker = (value: unknown): value is CoordinationWorker => record(value) && identifier(value.sessionID) && text(value.state) && typeof value.pending === "boolean" && typeof value.uncertain === "boolean" && typeof value.stopped === "boolean" && optional(value.ownerSessionID, identifier) && optional(value.taskID, identifier) && optional(value.note, text)
const decision = (value: unknown): value is CoordinationDecision => record(value) && identifier(value.key) && text(value.value) && integer(value.revision) && optional(value.workID, identifier) && optional(value.supersedes, integer)

export function projectDecisionIdentity(entry: CoordinationDecision): string {
  return JSON.stringify([entry.workID ?? null, entry.key])
}

export function matchesProjectContinuity(value: Pick<CoordinationContinuity, "groupID" | "masterSessionID" | "groupRevision" | "active">, target: ContinuityTarget): boolean {
  return value.groupID === target.id && value.masterSessionID === target.master.sessionID && value.groupRevision === target.revision && value.active === target.active
}

export function readProjectContinuity(reply: unknown, target: ContinuityTarget): CoordinationContinuity | undefined {
  const value = record(reply) ? reply.data : undefined
  if (!record(value) || value.groupID !== target.id || value.masterSessionID !== target.master.sessionID || value.groupRevision !== target.revision || value.active !== target.active || value.changed !== true || !identifier(value.revision) || typeof value.truncated !== "boolean" || !list(value.outcomes, outcome) || !list(value.workers, worker) || !list(value.decisions, decision) || !unique(value.outcomes, (row) => row.workID) || !unique(value.workers, (row) => row.sessionID) || !unique(value.decisions, projectDecisionIdentity)) return undefined
  return { groupID: target.id, masterSessionID: target.master.sessionID, groupRevision: target.revision, active: target.active, changed: true, revision: value.revision, truncated: value.truncated, outcomes: value.outcomes, workers: value.workers, decisions: value.decisions }
}

export function changesProjectInbox(event: unknown): boolean {
  if (!record(event) || !text(event.type)) return false
  return event.type === "coordination.request.escalated" || event.type.startsWith("session.review.") ||
    /^(?:permission|guardrail|question|form)\.(?:asked|created|replied|deferred|cancelled|timed_out)(?:\.1)?$/.test(event.type)
}
