import { isRestartRecoveryPromptText, reviewItemsInScope, type FormView, type PendingRequestView, type ReviewItemView, type SessionView } from "./projection"
import type { TeamPanelData, TeamSubagent } from "./ui/team-model"

export type DockedDecision =
  | { readonly key: string; readonly kind: "permission"; readonly source: "live"; readonly created: number; readonly order: number; readonly request: Extract<PendingRequestView, { kind: "permission" }> }
  | { readonly key: string; readonly kind: "guardrail"; readonly source: "live"; readonly created: number; readonly order: number; readonly request: Extract<PendingRequestView, { kind: "guardrail" }> }
  | { readonly key: string; readonly kind: "form"; readonly source: "live"; readonly created: number; readonly order: number; readonly request: Extract<PendingRequestView, { kind: "form" }> }
  | { readonly key: string; readonly kind: "subagent_question"; readonly source: "live"; readonly created: number; readonly order: number; readonly task: TeamSubagent; readonly question: NonNullable<TeamSubagent["question"]> }
  | { readonly key: string; readonly kind: ReviewItemView["kind"]; readonly source: "review"; readonly created: number; readonly order: number; readonly item: ReviewItemView }

export function uniqueStrings(values: readonly string[]): readonly string[] {
  return [...new Set(values)]
}

export function guardrailHeader(ruleIDs: readonly string[], action: string): string {
  const unique = uniqueStrings(ruleIDs.filter((rule) => rule.trim().length > 0))
  return unique.length > 0 ? `Guardrail · ${unique.join(", ")}` : `Guardrail · ${action}`
}

export function permissionHeader(action: string): string {
  return `Permission · ${action}`
}

export function formHeader(form: FormView, activeFieldIndex = 0): string {
  if (form.metadata?.kind === "question") {
    const field = form.fields[activeFieldIndex] ?? form.fields[0]
    if (field?.type === "multiselect" && field.options.length > 0) return "Question · choose any"
    if (field?.type === "boolean" || (field?.type === "string" && (field.options?.length ?? 0) > 0)) return "Question · choose one"
    return "Question · free text"
  }
  const total = Math.max(1, form.fields.length)
  const current = Math.min(total, Math.max(1, activeFieldIndex + 1))
  return `Form · field ${current} of ${total}`
}

export function subagentQuestionHeader(): string {
  return "Subagent question · free text"
}

export function recoveryHeader(): string {
  return "Restart recovery"
}

export function withQueuePosition(header: string, index: number, total: number): string {
  return total > 1 ? `${header} · ${index} of ${total}` : header
}

export function guardrailCommand(input: { readonly action: string; readonly resources: readonly string[]; readonly metadata?: Readonly<Record<string, unknown>> }): string | undefined {
  const metadataCommand = input.metadata?.command
  if (typeof metadataCommand === "string" && metadataCommand.trim().length > 0) return metadataCommand
  if (input.action.toLowerCase() === "shell") {
    const unique = uniqueStrings(input.resources.filter((resource) => resource.trim().length > 0))
    return unique.length > 0 ? unique.join("\n") : undefined
  }
  return undefined
}

export function actionableDecisions(input: {
  readonly view?: SessionView
  readonly team?: TeamPanelData
  readonly activeSessionID?: string
}): readonly DockedDecision[] {
  const view = input.view
  const activeSessionID = input.activeSessionID
  if (view === undefined || activeSessionID === undefined || view.id !== activeSessionID) return []
  const liveRequests: readonly DockedDecision[] = view.requests.map((request, index) => {
    if (request.kind === "guardrail") {
      return { key: `live:${request.id}`, kind: "guardrail", source: "live", created: request.created ?? request.askedAt, order: index, request }
    }
    if (request.kind === "permission") {
      return { key: `live:${request.id}`, kind: "permission", source: "live", created: request.created ?? request.askedAt, order: index, request }
    }
    return { key: `live:${request.id}`, kind: "form", source: "live", created: request.created ?? request.askedAt, order: index, request }
  })
  const scopedReviews = reviewItemsInScope(view)
  const recoverySessions = new Set(scopedReviews.filter((item) => item.kind === "recovery").map((item) => item.sessionID))
  const childQuestions: readonly DockedDecision[] = input.team?.status === "ready" && input.team.rootID === activeSessionID
    ? input.team.tasks
      .filter((task) =>
        task.parentID === activeSessionID &&
        task.state === "waiting" &&
        task.question !== undefined &&
        task.question.deferred !== true &&
        task.stoppedRecovery === undefined &&
        !recoverySessions.has(task.sessionID) &&
        !isRestartRecoveryPromptText(task.question.text))
      .map((task, index) => ({
        key: `child:${task.sessionID}:${task.question!.id}`,
        kind: "subagent_question" as const,
        source: "live" as const,
        created: task.updatedAt,
        order: liveRequests.length + index,
        task,
        question: task.question!,
      }))
    : []
  const policy = view.autonomy
  const dockReviews = policy?.effective?.deferred === false && !policy.effectivePending
  const reviewItems: readonly DockedDecision[] = scopedReviews
    .filter((item) => item.kind === "recovery" || (dockReviews && !(item.kind === "subagent_question" && (item.reason === "restart" || recoverySessions.has(item.sessionID) || isRestartRecoveryPromptText(item.text)))))
    .map((item, index) => ({
      key: `review:${item.itemID}`,
      kind: item.kind,
      source: "review" as const,
      created: item.created,
      order: liveRequests.length + childQuestions.length + index,
      item,
    }))
  const blocked = (entry: DockedDecision) => entry.source === "live" && entry.kind === "subagent_question" && liveRequests.length > 0 ? 1 : 0
  return [...liveRequests, ...childQuestions, ...reviewItems].toSorted((left, right) => blocked(left) - blocked(right) || left.created - right.created || left.order - right.order || left.key.localeCompare(right.key))
}

export function collapsedDecisionLabel(decision: DockedDecision): { readonly kind: string; readonly full: string } {
  const kind = decision.kind === "guardrail" ? "Guardrail"
    : decision.kind === "permission" ? "Permission"
    : decision.kind === "recovery" ? "Restart recovery"
    : decision.kind === "subagent_question" ? "Subagent question"
    : decision.kind === "form" ? (decision.request.form.metadata?.kind === "question" ? "Question" : "Form")
    : (decision.item.kind === "question" && decision.item.form.metadata?.kind === "question" ? "Question" : "Form")
  return { kind, full: `${kind} pending · Enter to review` }
}

export function focusedDecision(decisions: readonly DockedDecision[], chosen: string | undefined): DockedDecision | undefined {
  return decisions.find((decision) => decision.key === chosen) ?? decisions[0]
}

export function nextCollapsedKey(current: string | undefined, decisions: readonly DockedDecision[]): string | undefined {
  if (current === undefined || decisions.length === 0) return undefined
  return decisions[0]!.key === current ? current : undefined
}
