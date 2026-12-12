export * as Guardrail from "./guardrail"

export type DecisionChoice = "allow" | "deny" | "escalate" | "approve_all" | "approve" | "reject"
export type Authority = "baseline" | "yolo"
export type EscalationReason = keyof typeof descriptions | "escalated" | "low_confidence" | "conflicting_grades"
type Escalation = { authority?: Authority; reason?: EscalationReason; choice?: DecisionChoice; confidence?: number; grades?: readonly { choice: DecisionChoice; confidence: number; evidence: string }[] }
export const staleAfterMs = 900_000

const descriptions = {
  unavailable: "the decision model or its authenticated route is unavailable",
  "invalid-request": "the decision request is invalid",
  "provider-failed": "the provider request failed",
  timeout: "the decision request timed out",
  "input-too-large": "the decision input exceeds the supported size",
  "invalid-output": "the decision response failed validation",
  refused: "the provider or model refused the decision request",
  "truncated-output": "the decision response was truncated or did not finish",
  "unsupported-output": "the selected route does not support strict structured decisions",
} as const


export function escalationText(input: Escalation) {
  const authority = input.authority === "baseline" ? "Baseline assessment · " : input.authority === "yolo" ? "YOLO assessment · " : ""
  if (input.reason && Object.hasOwn(descriptions, input.reason))
    return `${authority}Decision unavailable · ${descriptions[input.reason as keyof typeof descriptions]} · Review this request manually${input.reason === "unsupported-output" ? ", or configure a decision helper on a supported strict structured-output route." : ". No automatic approval was granted."}`
  if (!input.reason && input.choice === undefined && input.confidence === undefined && !input.grades?.length)
    return `${authority}Decision unavailable · diagnostic reason was not recorded · Review this request manually.`
  const details = [
    ...(input.choice === undefined ? [] : [`choice ${input.choice}`]),
    ...(input.confidence === undefined ? [] : [`confidence ${input.confidence}`]),
  ]
  if (input.reason === "low_confidence")
    return `${authority}Decision requires human review · confidence below the approval threshold${details.length ? ` · ${details.join(" · ")}` : ""} · Review this request manually.`
  if (input.reason === "conflicting_grades")
    return `${authority}Decision requires human review · conflicting approval and rejection grades${details.length ? ` · ${details.join(" · ")}` : ""} · Review this request manually.`
  const outcome = input.choice === "escalate" ? "Decision model escalated this review" : "Decision requires human review"
  return `${authority}${outcome}${details.length ? ` · ${details.join(" · ")}` : ""} · Review this request manually.`
}
