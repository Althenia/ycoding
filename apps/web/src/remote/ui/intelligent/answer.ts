import { AtelierSpec, AtelierStream } from "@ycoding-ai/remote/atelier"
import type { SessionView } from "../../projection"
import { blockScope } from "./block-state"
import type { Spec } from "./engine"

export type AnswerBlock = { readonly id: string; readonly revision: number; readonly spec: Spec; readonly scope: string }

const FENCE = "```ycoding-ui"

export function answerProse(text: string, viewsShown = false): string {
  if (!text.includes(FENCE)) return text
  const compiled = AtelierStream.compile(text)
  return compiled.segments.map(segment => {
    if (segment.type === "text") return segment.text.trim()
    if (segment.type === "pending") return "Interactive view"
    if (segment.type === "issue") {
      const issue = compiled.issues[segment.index]
      return issue ? AtelierSpec.messages[issue.code] : "Malformed UI component"
    }
    if (segment.type === "legacy") return compiled.legacy[segment.index]?.title ?? ""
    const block = compiled.blocks.find(entry => entry.id === segment.id)
    return !block || viewsShown && block.state.type !== "invalid" ? "" : block.spec.fallback
  }).filter(Boolean).join("\n\n")
}

export function answerBlocks(messageID: string, ordinal: number, text: string): readonly AnswerBlock[] {
  if (!text.includes(FENCE)) return []
  return AtelierStream.compile(text).blocks.flatMap(block => block.state.type === "invalid" ? [] : [{ id: block.id, revision: block.revision, spec: block.spec, scope: blockScope(messageID, ordinal, block.id) }])
}

export function answerText(view: SessionView | undefined, messageID: string, ordinal: number): string | undefined {
  const message = view?.messages.find(entry => entry.id === messageID)
  if (message?.kind !== "assistant" || message.shortened) return undefined
  const part = message.parts.find(entry => entry.kind === "text" && entry.ordinal === ordinal)
  return part?.kind === "text" ? part.text : undefined
}
