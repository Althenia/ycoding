import { replaceEqualDeep } from "@tanstack/solid-query"
import { dotSteerDisplay, visibleTranscriptMessages, type RemoteMessageView } from "../projection"
import { mergeGuardrailDecisions, type GuardrailDecisionView } from "../decision-grades"
import type { UnitDetails } from "./prompt-units"

export type TranscriptRow =
  | { readonly kind: "message"; readonly id: string; readonly message: RemoteMessageView; readonly continued: boolean }
  | { readonly kind: "decision"; readonly id: string; readonly decision: GuardrailDecisionView }
  | { readonly kind: "details"; readonly id: string; readonly details: UnitDetails }

export function rowKey(message: RemoteMessageView): string {
  return message.kind === "compaction" && message.jobID ? message.jobID : message.id
}

export function transcriptHistory(visible: readonly RemoteMessageView[], previous: readonly RemoteMessageView[]): readonly RemoteMessageView[] {
  const boundary = visible.findLastIndex((message) => message.kind === "user" ? message.state !== "pending"
    : message.kind === "synthetic" && !message.pending && dotSteerDisplay(message) !== undefined)
  const length = Math.max(0, boundary)
  return previous.length === length && previous.every((entry, index) => entry === visible[index]) ? previous : visible.slice(0, length)
}

export function transcriptRows(messages: readonly RemoteMessageView[], decisions: readonly GuardrailDecisionView[], details: ReadonlyMap<string, UnitDetails> = new Map(), previous: readonly TranscriptRow[] = []): readonly TranscriptRow[] {
  const checkpoint = (message: RemoteMessageView) => message.kind === "compaction" && message.status === "completed" || message.kind === "synthetic" && message.metadata?.compactionCheckpoint !== undefined
  const pending = (message: RemoteMessageView) => message.kind === "user" && message.state === "pending" || message.kind === "synthetic" && message.pending === true
  const first = messages.find((message) => message.kind !== "compaction" && !checkpoint(message) && !pending(message) && "created" in message && message.created !== undefined)
  const floor = first && "created" in first ? first.created : undefined
  const settlements = floor === undefined ? [] : mergeGuardrailDecisions([], decisions).filter((decision) => decision.reply === "reject" && decision.created >= floor)
  const rows: TranscriptRow[] = []
  let next = 0
  const drain = (through: number) => {
    while (next < settlements.length && settlements[next]!.created <= through) {
      const decision = settlements[next++]!
      rows.push({ kind: "decision", id: `guardrail:${decision.requestID}`, decision })
    }
  }
  const visible = visibleTranscriptMessages(messages)
  for (const message of visible.filter((message) => !pending(message))) {
    if (message.kind !== "compaction") drain("created" in message ? message.created ?? 0 : 0)
    if (message.kind !== "assistant") {
      rows.push({ kind: "message", id: rowKey(message), message, continued: false })
      const unit = details.get(message.id)
      if (unit) rows.push({ kind: "details", id: `details:${message.id}`, details: unit })
      continue
    }
    const unit = details.get(message.id)
    if (unit) rows.push({ kind: "details", id: `details:${message.id}`, details: unit })
    let start = 0
    let time = message.created
    for (let index = 0; index < message.parts.length; index++) {
      const part = message.parts[index]!
      const at = part.kind === "text" ? time : part.started ?? time
      if (settlements[next] && settlements[next]!.created <= at) {
        if (index > start) rows.push({ kind: "message", id: segmentKey(message, start), message: { ...message, parts: message.parts.slice(start, index) }, continued: true })
        drain(at)
        start = index
      }
      time = Math.max(time, part.kind === "text" ? at : part.completed ?? at)
    }
    rows.push({ kind: "message", id: segmentKey(message, start), message: start === 0 ? message : { ...message, parts: message.parts.slice(start) }, continued: false })
  }
  drain(Infinity)
  for (const message of visible) if (pending(message)) rows.push({ kind: "message", id: rowKey(message), message, continued: false })
  if (previous.length === 0) return rows.length === 0 ? previous : rows
  let byID: Map<string, TranscriptRow> | undefined
  const shared = rows.map((row, index) => {
    if (previous[index]?.id !== row.id) byID ??= new Map(previous.map((item) => [item.id, item]))
    const prior = byID ? byID.get(row.id) : previous[index]
    if (prior?.kind === "message" && row.kind === "message" && prior.message === row.message && prior.continued === row.continued) return prior
    if (prior?.kind === "details" && row.kind === "details" && prior.details === row.details) return prior
    return replaceEqualDeep(prior, row)
  })
  return previous.length === shared.length && shared.every((row, index) => row === previous[index]) ? previous : shared
}

function segmentKey(message: Extract<RemoteMessageView, { kind: "assistant" }>, start: number): string {
  const part = message.parts[start]
  return start === 0 || part === undefined ? message.id : `${message.id}:${part.kind}:${part.kind === "tool" ? part.callID : part.ordinal}`
}
