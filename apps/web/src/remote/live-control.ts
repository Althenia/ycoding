import { interactionMachineLabel, interactionOutcomeLabel, interactionPauseReasonLabel, interactionTaskLabel, interactionViewLabel, isInteractionOutcome, isInteractionPauseReason, type InteractionStatus } from "./interaction-control"

type FactKind = "instruction" | "correction" | "pause" | "approval" | "outcome" | "termination"
export type LiveControlFactState = "done" | "waiting" | "interrupted" | "failed"
export type LiveControlNotice = { readonly kind: "liveControl"; readonly label: string; readonly summary?: string; readonly state: LiveControlFactState }

export type BoardLive = {
  readonly anchorMessageID?: string
  readonly state: "pending" | "active" | "paused"
  readonly label: string
  readonly machine?: string
  readonly detail?: string
}

const kinds: ReadonlyArray<FactKind> = ["instruction", "correction", "pause", "approval", "outcome", "termination"]
const isKind = (value: unknown): value is FactKind => typeof value === "string" && kinds.some((kind) => kind === value)
const text = (value: unknown, limit: number): value is string =>
  typeof value === "string" && value.length > 0 && value.length <= limit && !/[\u0000-\u001f\u007f]/u.test(value)
const record = (value: unknown): Record<string, unknown> | undefined =>
  value !== null && typeof value === "object" && !Array.isArray(value) ? Object.fromEntries(Object.entries(value)) : undefined

function factLabel(fact: Record<string, unknown>, kind: FactKind): { readonly label: string; readonly state: LiveControlFactState } | undefined {
  const spoken = fact.source === "spoken" ? "Spoken" : "Typed"
  if (kind === "instruction") return { label: `${spoken} instruction`, state: "done" }
  if (kind === "correction") return { label: `${spoken} correction`, state: "done" }
  if (kind === "approval") return { label: "Approved on the Mac", state: "done" }
  if (kind === "pause") return isInteractionPauseReason(fact.reason) ? { label: `Paused · ${interactionPauseReasonLabel(fact.reason)}`, state: "waiting" } : undefined
  if (kind === "termination") return fact.scope === "action" || fact.scope === "control"
    ? { label: fact.scope === "action" ? "Stopped action" : "Stopped control", state: "interrupted" } : undefined
  if (!isInteractionOutcome(fact.outcome) || fact.outcome === "offered") return undefined
  const state = fact.outcome === "verified" ? "done" : fact.outcome === "dispatched" ? "waiting" : fact.outcome === "failed" ? "failed" : "interrupted"
  return { label: interactionOutcomeLabel(fact.outcome), state }
}

export function liveControlNotice(metadata: unknown): LiveControlNotice | undefined {
  const fact = record(record(metadata)?.liveControl)
  if (!fact || !isKind(fact.kind) || (fact.summary !== undefined && !text(fact.summary, 256))) return undefined
  const described = factLabel(fact, fact.kind)
  if (!described) return undefined
  return { kind: "liveControl", label: `Live control · ${described.label}`, ...(text(fact.summary, 256) ? { summary: fact.summary } : {}), state: described.state }
}

export function boardLive(status: InteractionStatus, machine: string | undefined): BoardLive | undefined {
  if (status.state !== "pending" && status.state !== "active" && status.state !== "paused") return undefined
  const anchor = status.state === "pending" ? undefined : status.task?.anchor?.messageID
  const machineLabel = interactionMachineLabel(status, machine)
  const detail = interactionTaskLabel(status)
  return {
    ...(anchor === undefined ? {} : { anchorMessageID: anchor }),
    state: status.state,
    label: interactionViewLabel(status),
    ...(machineLabel === undefined ? {} : { machine: machineLabel }),
    ...(detail === undefined ? {} : { detail }),
  }
}
