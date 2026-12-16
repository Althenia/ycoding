import { AtelierStream } from "@ycoding-ai/remote/atelier"
import type { SessionView } from "../../projection"
import { blockScope } from "./block-state"
import type { Spec } from "./engine"

export type AnswerBlock = { readonly id: string; readonly revision: number; readonly spec: Spec; readonly scope: string }

const FENCE = "```ycoding-ui"

export function answerProse(text: string): string {
  if (!text.includes(FENCE)) return text
  return AtelierStream.compile(text).segments.flatMap(segment => segment.type === "text" ? [segment.text.trim()] : []).filter(Boolean).join("\n\n")
}

export function answerBlocks(messageID: string, ordinal: number, text: string): readonly AnswerBlock[] {
  if (!text.includes(FENCE)) return []
  return AtelierStream.compile(text).blocks.flatMap(block => block.state.type === "invalid" ? [] : [{ id: block.id, revision: block.revision, spec: block.spec, scope: blockScope(messageID, ordinal, block.id) }])
}

export function answerText(view: SessionView | undefined, messageID: string, ordinal: number): string | undefined {
  const message = view?.messages.find(entry => entry.id === messageID)
  if (message?.kind !== "assistant") return undefined
  const part = message.parts.find(entry => entry.kind === "text" && entry.ordinal === ordinal)
  return part?.kind === "text" ? part.text : undefined
}
