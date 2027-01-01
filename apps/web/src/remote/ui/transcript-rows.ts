import { replaceEqualDeep } from "@tanstack/solid-query"
import { mediaLabels } from "../presentation/media-results"
import { isCompactionRecord, visibleTranscriptMessages, type RemoteMessageView } from "../projection"
import { mergeGuardrailDecisions, type GuardrailDecisionView } from "../decision-grades"

export type TranscriptRow =
  | { readonly kind: "message"; readonly id: string; readonly message: RemoteMessageView; readonly continued: boolean }
  | { readonly kind: "decision"; readonly id: string; readonly decision: GuardrailDecisionView }
  | { readonly kind: "gap"; readonly id: string; readonly failed: boolean }

export type TranscriptGap = { readonly after: string; readonly failed?: true }

export const noAnswer = "The model finished without writing an answer."

export function sessionWorking(status: string | undefined, tasks: readonly { readonly state: string }[], shells: readonly { readonly status: string }[]): boolean {
  return status === "running"
    || tasks.some((task) => ["starting", "running", "supervising", "cancelling"].includes(task.state))
    || shells.some((shell) => shell.status === "running")
}

export function unansweredID(messages: readonly RemoteMessageView[], working: boolean): string | undefined {
  if (working) return undefined
  const last = messages.findLast((message) => message.kind === "assistant")
  if (last?.kind !== "assistant" || last.shortened || last.completed === undefined || last.error !== undefined) return undefined
  if (last.finish !== "stop" && last.finish !== "length" && last.finish !== "content-filter") return undefined
  const answered = last.parts.some((part) => part.kind === "text" && part.text.trim() !== "" || part.kind === "tool" && mediaLabels(part).length > 0)
  const unsettled = last.parts.some((part) => part.kind === "tool" && part.status !== "completed" && part.status !== "failed")
  return answered || unsettled ? undefined : last.id
}

export function transcriptRows(messages: readonly RemoteMessageView[], decisions: readonly GuardrailDecisionView[], previous: readonly TranscriptRow[] = [], working = false, gap?: TranscriptGap): readonly TranscriptRow[] {
  const unanswered = unansweredID(messages, working)
  const pending = (message: RemoteMessageView) => message.kind === "user" && message.state === "pending" || message.kind === "synthetic" && message.pending === true
  const first = messages.find((message) => !isCompactionRecord(message) && !pending(message) && "created" in message && message.created !== undefined)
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
  const hole = gap === undefined ? undefined : messages.findIndex((message) => message.id === gap.after)
  const above = gap === undefined || hole === undefined || hole < 0 ? undefined : new Set(messages.slice(0, hole + 1).map((message) => message.id))
  let open = above !== undefined
  for (const message of visible.filter((message) => !pending(message))) {
    const at = "created" in message ? message.created ?? 0 : 0
    if (gap !== undefined && open && !above!.has(message.id)) {
      open = false
      rows.push({ kind: "gap", id: `gap:${gap.after}`, failed: gap.failed === true })
      while (next < settlements.length && settlements[next]!.created <= at) next += 1
    }
    drain(at)
    if (message.kind !== "assistant") {
      rows.push({ kind: "message", id: message.id, message, continued: false })
      continue
    }
    if (!message.shortened && message.parts.length === 0 && message.completed !== undefined && !message.error && message.id !== unanswered) continue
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
  for (const message of visible) if (pending(message)) rows.push({ kind: "message", id: message.id, message, continued: false })
  if (previous.length === 0) return rows.length === 0 ? previous : rows
  let byID: Map<string, TranscriptRow> | undefined
  const shared = rows.map((row, index) => {
    if (previous[index]?.id !== row.id) byID ??= new Map(previous.map((item) => [item.id, item]))
    const prior = byID ? byID.get(row.id) : previous[index]
    if (prior?.kind === "message" && row.kind === "message" && prior.message === row.message && prior.continued === row.continued) return prior
    return replaceEqualDeep(prior, row)
  })
  return previous.length === shared.length && shared.every((row, index) => row === previous[index]) ? previous : shared
}

function segmentKey(message: Extract<RemoteMessageView, { kind: "assistant" }>, start: number): string {
  const part = message.parts[start]
  return start === 0 || part === undefined ? message.id : `${message.id}:${part.kind}:${part.kind === "tool" ? part.callID : part.ordinal}`
}
