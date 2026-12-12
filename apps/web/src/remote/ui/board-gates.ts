import { collapsedDecisionLabel, type DockedDecision } from "../decision-dock"
import type { BoardGate } from "./board-model"

export function boardGate(decision: DockedDecision, rootID: string | undefined): BoardGate {
  const sessionID = decision.source === "review" ? decision.item.sessionID : decision.kind === "subagent_question" ? decision.task.sessionID : rootID
  return { key: decision.key, kind: decision.kind, title: collapsedDecisionLabel(decision).kind, ...(sessionID === undefined ? {} : { sessionID }) }
}

export function boardGates(decisions: readonly DockedDecision[], rootID: string | undefined): readonly BoardGate[] {
  return decisions.map((decision) => boardGate(decision, rootID))
}

export function wiresLive(wires: readonly { readonly tone: string }[], visible: boolean): boolean {
  return visible && wires.some((wire) => wire.tone === "pending")
}
