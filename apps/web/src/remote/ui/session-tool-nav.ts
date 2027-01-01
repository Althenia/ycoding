import { transcriptPartVisible, type RemoteMessageView } from "../projection"
import { onScreenEvent } from "./intelligent/screen-events"
import { claimScreenJump } from "./intelligent/screen-nav"
import { emptyRecall, recallReading, type RecallState } from "../presentation/cue-recall"

export type SessionToolScreen = 73 | 74 | 75 | 76 | 78 | 79 | 80

export const SESSION_TOOL_SCREENS: readonly SessionToolScreen[] = [73, 74, 75, 76, 78, 79, 80]

export function isSessionToolScreen(value: unknown): value is SessionToolScreen {
  return typeof value === "number" && Number.isInteger(value) && (SESSION_TOOL_SCREENS as readonly number[]).includes(value)
}

export function onSessionToolScreen(screen: SessionToolScreen, handler: (event: Event) => void): () => void {
  return onScreenEvent((value, event) => {
    if (value === screen) handler(event)
  })
}

export function claimSessionToolJump(event: Event): boolean {
  return claimScreenJump(event)
}

export function sessionToolPrerequisite(screen: SessionToolScreen, recall: RecallState = emptyRecall): string {
  if (screen === 73) return "Select a Session to pin, archive, restore, rename, fork, move (idle root Sessions to an advertised workspace) or delete it."
  if (screen === 74) return "Open a Session with side chats enabled to start or inspect a related thread."
  if (screen === 75) return "No pending messages in this Session. Queue a message while a turn is running to promote it, copy its text or withdraw it."
  if (screen === 76) return "Goal controls require an open Session with autonomy state."
  if (screen === 78) return "No user prompts in this Session yet. Send a prompt to use the prompt map."
  if (screen === 79) return "No tool calls in the loaded conversation. Choose a Session that used a tool to inspect its input and output."
  return recallReading(recall) ?? "No recall sources are recorded in this Session yet. Recall entries appear after Cue & Recall runs."
}

export function hasTranscriptTool(message: RemoteMessageView) {
  return message.kind === "assistant" && message.parts.some(part => part.kind === "tool" && transcriptPartVisible(part))
}

type QueryableNode = {
  readonly getAttribute: (name: string) => string | null
}

type QueryableRoot<T extends QueryableNode> = {
  readonly querySelector: (selector: string) => T | null
}

export type TranscriptScreenTarget<T extends QueryableNode> = {
  readonly element: T
  readonly shouldClick: boolean
}

export function resolveTranscriptScreenTarget<T extends QueryableNode>(
  root: QueryableRoot<T>,
  screen: 78 | 79 | 80,
): TranscriptScreenTarget<T> | undefined {
  if (screen === 78) {
    const element = root.querySelector(".transcript-navigation__tick--visible") ?? root.querySelector(".transcript-navigation__tick")
    if (!element) return undefined
    return { element, shouldClick: false }
  }
  if (screen === 79) {
    const element = root.querySelector(".transcript-tool--error .transcript-tool__toggle") ?? root.querySelector(".transcript-tool__toggle")
    if (!element) return undefined
    return { element, shouldClick: element.getAttribute("aria-expanded") === "false" }
  }
  const element = root.querySelector(".transcript-recall[data-outcome] .transcript-notice__toggle")
  if (!element) return undefined
  return { element, shouldClick: element.getAttribute("aria-expanded") === "false" }
}

export function sessionGoalTerminalLabel(goal: { readonly status: string; readonly text?: string } | undefined): string | undefined {
  if (!goal || goal.status === "active") return undefined
  const status = goal.status === "completed" || goal.status === "stopped" || goal.status === "exhausted" ? goal.status : undefined
  if (!status) return undefined
  const text = goal.text?.trim()
  return text ? `Goal ${status} · ${text}` : `Goal ${status}`
}
