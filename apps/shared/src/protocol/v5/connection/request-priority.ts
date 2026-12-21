import type { Scope } from "../../generated/v5/index.js"

export type RequestPriority = "ordinary" | "intent" | "decision"

export function mutationLane(scope?: Scope) {
  const target = scope?.target
  if (target?.case === "session" || target?.case === "form") return target.value
  if (target?.case === "globalForm") return "global-form"
  return null
}

export function independentSessionDecision(operation: string): boolean {
  switch (operation) {
    case "session.permission.reply":
    case "session.permission.reject":
    case "session.guardrail.request.reply":
    case "session.guardrail.request.cancel":
    case "session.guardrail.request.retry":
    case "session.question.reply":
    case "session.question.reject":
    case "session.subagent.answer":
    case "session.review.decide":
    case "session.autonomy.set":
    case "session.interaction.resume":
    case "session.interaction.stop":
    case "session.interaction.control":
    case "session.interrupt":
    case "session.turn.interrupt":
    case "session.remove":
    case "session.archive":
    case "session.unarchive":
    case "session.subagent.cancel":
    case "session.team.shell.kill":
    case "session.subagent.message":
    case "session.subagent.resume":
    case "session.team.shell.control":
    case "shell.remove":
    case "coordination.detach":
    case "coordination.delete":
      return true
    default:
      return false
  }
}

export function requestPriority(operation: string): RequestPriority {
  switch (operation) {
    case "session.permission.reply":
    case "session.permission.reject":
    case "session.guardrail.request.reply":
    case "session.guardrail.request.cancel":
    case "session.guardrail.request.retry":
    case "session.question.reply":
    case "session.question.reject":
    case "session.form.reply":
    case "session.form.cancel":
    case "session.review.decide":
    case "session.autonomy.set":
    case "session.subagent.answer":
    case "session.interaction.resume":
    case "session.interaction.stop":
    case "session.interaction.control":
    case "session.turn.interrupt":
    case "session.interrupt":
    case "session.remove":
    case "session.archive":
    case "session.unarchive":
    case "session.subagent.cancel":
    case "session.team.shell.kill":
    case "session.subagent.message":
    case "session.subagent.resume":
    case "session.team.shell.control":
    case "shell.remove":
    case "coordination.detach":
    case "coordination.delete":
      return "decision"
    case "session.switchModel":
    case "session.switchAgent":
    case "session.subagent.switchModel":
    case "session.prompt":
    case "session.command":
    case "session.turn.start":
    case "session.turn.steer":
    case "session.pending.edit":
    case "session.pending.steer":
    case "session.pending.remove":
      return "intent"
    default:
      return "ordinary"
  }
}

export class RequestTurns {
  private prioritized = 0

  rank(priority: RequestPriority) {
    if (priority === "decision") return 0
    if (priority === "ordinary") return this.prioritized >= 4 ? 1 : 3
    return 2
  }

  record(priority: RequestPriority) {
    if (priority === "decision") return
    this.prioritized = priority === "ordinary" ? 0 : Math.min(4, this.prioritized + 1)
  }
}
