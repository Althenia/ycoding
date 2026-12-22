import { Guardrail } from "./guardrail"

export type GradeView = { readonly choice: string; readonly confidence: number; readonly evidence: string }
export type EscalationReasonView = Guardrail.EscalationReason
export type DecisionProvenanceView = { readonly authority?: Guardrail.Authority; readonly reason?: EscalationReasonView; readonly choice?: string; readonly confidence?: number; readonly grades?: readonly GradeView[] }
export type DecisionMaker = "manual" | "decision-model" | "coordinator"
export type GuardrailDecisionView = DecisionProvenanceView & {
  readonly sessionID: string
  readonly requestID: string
  readonly created: number
  readonly reply: "once" | "always" | "reject"
  readonly ruleIDs?: readonly string[]
  readonly closed?: "expired" | "cancelled"
  readonly decidedBy?: DecisionMaker
  readonly source?: { readonly type: "tool"; readonly messageID: string; readonly callID: string } | { readonly type: "external"; readonly invocationID: string }
}

const choices = ["allow", "deny", "escalate", "approve_all", "approve", "reject"]
const escalationReasons: readonly EscalationReasonView[] = [
  "unavailable", "invalid-request", "provider-failed", "timeout", "input-too-large",
  "invalid-output", "refused", "truncated-output", "unsupported-output",
  "escalated", "low_confidence", "conflicting_grades",
]

export function readEscalationReason(value: unknown): EscalationReasonView | undefined {
  return typeof value === "string" ? escalationReasons.find((reason) => reason === value) : undefined
}

export function escalationText(view: DecisionProvenanceView): string {
  return Guardrail.escalationText({
    ...(view.authority === undefined ? {} : { authority: view.authority }),
    ...(view.reason === undefined ? {} : { reason: view.reason }),
    ...(view.choice !== undefined && choices.includes(view.choice) ? { choice: view.choice as Guardrail.DecisionChoice } : {}),
    ...(view.confidence === undefined ? {} : { confidence: view.confidence }),
    ...(view.grades !== undefined && view.grades.every((grade) => choices.includes(grade.choice))
      ? { grades: view.grades.map((grade) => ({ choice: grade.choice as Guardrail.DecisionChoice, confidence: grade.confidence, evidence: grade.evidence })) } : {}),
  })
}

export function humanReviewText(view: DecisionProvenanceView): string {
  return `${escalationText(view)} — your decision is required.`
}

export function readGrades(value: unknown): readonly GradeView[] | undefined {
  if (!Array.isArray(value)) return undefined
  const grades = value.flatMap((grade): readonly GradeView[] => record(grade) && typeof grade.choice === "string" && grade.choice.trim() !== "" &&
    confidence(grade.confidence) && typeof grade.evidence === "string" && grade.evidence.trim() !== "" && grade.evidence.length <= 500
    ? [{ choice: grade.choice, confidence: grade.confidence, evidence: grade.evidence }] : [])
  return grades.length === value.length ? grades : undefined
}

export function readGuardrailProvenance(value: unknown): DecisionProvenanceView | undefined {
  if (!record(value)) return undefined
  if (value.authority !== undefined && value.authority !== "baseline" && value.authority !== "yolo") return undefined
  if (value.choice !== undefined && (typeof value.choice !== "string" || !choices.includes(value.choice))) return undefined
  if (value.confidence !== undefined && !confidence(value.confidence)) return undefined
  const grades = readGrades(value.grades)
  return {
    ...(value.authority === "baseline" || value.authority === "yolo" ? { authority: value.authority } : {}),
    ...(readEscalationReason(value.reason) === undefined ? {} : { reason: readEscalationReason(value.reason) }),
    ...(typeof value.choice === "string" ? { choice: value.choice } : {}),
    ...(confidence(value.confidence) ? { confidence: value.confidence } : {}),
    ...(grades !== undefined && grades.every((grade) => choices.includes(grade.choice)) ? { grades } : {}),
  }
}

export function readGradedAnswers(value: unknown): readonly { readonly name: string; readonly grades: readonly GradeView[] }[] {
  if (!record(value) || !record(value.response) || !Array.isArray(value.response.answers)) return []
  return value.response.answers.flatMap((answer) => {
    if (!record(answer) || answer.type !== "choice" || typeof answer.name !== "string") return []
    const grades = readGrades(answer.grades)
    return grades?.length ? [{ name: answer.name, grades }] : []
  })
}

function decisionSource(source: unknown): GuardrailDecisionView["source"] {
  if (!record(source)) return undefined
  if (source.type === "external" && typeof source.invocationID === "string" && source.invocationID)
    return { type: "external", invocationID: source.invocationID }
  if ((source.type === "tool" || source.type === undefined) && typeof source.messageID === "string" && source.messageID && typeof source.callID === "string" && source.callID)
    return { type: "tool", messageID: source.messageID, callID: source.callID }
  return undefined
}

function readDecisionMaker(value: unknown): DecisionMaker | undefined {
  return value === "manual" || value === "decision-model" || value === "coordinator" ? value : undefined
}

export function readGuardrailDecisions(value: unknown, sessionID: string): readonly GuardrailDecisionView[] | undefined {
  if (!record(value) || !record(value.data) || !Array.isArray(value.data.decisions)) return undefined
  return value.data.decisions.flatMap((item): readonly GuardrailDecisionView[] => {
    if (!record(item) || item.sessionID !== sessionID || typeof item.requestID !== "string" || typeof item.created !== "number" ||
      !Number.isFinite(item.created) || item.created < 0 || (item.reply !== "once" && item.reply !== "always" && item.reply !== "reject")) return []
    const source = decisionSource(item.source)
    const closed = item.reason === "expired" || item.reason === "cancelled" ? item.reason : undefined
    const decidedBy = closed ? undefined : readDecisionMaker(item.decidedBy) ?? (item.actor === "coordinator" ? "coordinator" : undefined)
    return [{ sessionID, requestID: item.requestID, created: item.created, reply: item.reply, ...readGuardrailProvenance(item),
      ...(source ? { source } : {}),
      ...(closed ? { closed } : {}),
      ...(decidedBy ? { decidedBy } : {}),
      ...(Array.isArray(item.ruleIDs) && item.ruleIDs.every((rule) => typeof rule === "string") ? { ruleIDs: item.ruleIDs } : {}),
    }]
  })
}

export function mergeGuardrailDecisions(prior: readonly GuardrailDecisionView[], incoming: readonly GuardrailDecisionView[]): readonly GuardrailDecisionView[] {
  const rows = new Map(prior.map(item => [item.requestID, item]))
  for (const item of incoming) {
    const previous = rows.get(item.requestID)
    const same = previous?.sessionID === item.sessionID && previous.reply === item.reply
    const preserved = same && item.closed === undefined && item.decidedBy === undefined && previous.decidedBy !== undefined
      ? { decidedBy: previous.decidedBy }
      : {}
    const merged: GuardrailDecisionView = same ? { ...previous, ...item, ...preserved } : item
    if (merged.closed !== undefined && merged.decidedBy !== undefined) {
      const next: GuardrailDecisionView = { ...merged }
      Reflect.deleteProperty(next, "decidedBy")
      rows.set(item.requestID, next)
      continue
    }
    rows.set(item.requestID, merged)
  }
  return [...rows.values()]
    .sort((left, right) => left.created - right.created || left.requestID.localeCompare(right.requestID)).slice(-100)
}

export function gradeLabel(choice: string): string {
  return ({ allow: "Allow", deny: "Deny", approve_all: "Approve all", approve: "Approve", reject: "Reject", escalate: "Escalate" } as Readonly<Record<string, string>>)[choice] ?? choice
}

function record(value: unknown): value is Record<string, unknown> { return typeof value === "object" && value !== null && !Array.isArray(value) }
function confidence(value: unknown): value is number { return typeof value === "number" && Number.isFinite(value) && value >= 0 && value <= 1 }
