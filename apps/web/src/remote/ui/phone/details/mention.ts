import { batch } from "solid-js"
import { applyMention, type ComposerOption } from "../../composer-logic"
import { useComposerMemory } from "../../composer-memory"
import type { PhoneProps } from "../contract"

export function useDraftMention(phone: PhoneProps) {
  const memory = useComposerMemory()
  return (option: ComposerOption) => {
    const target = phone.catalogTarget
    if (!target) return
    const key = memory.scope(target)
    if (memory.submitting().has(key)) return phone.notify("Wait for the current message to settle before editing.", true)
    const before = memory.text(target)
    const base = before ? `${before}\n` : ""
    const next = applyMention(base, base.length, base.length, option, memory.context(key).parts)
    batch(() => {
      phone.draft(next.text.slice(base.length))
      if (memory.text(target) === next.text) memory.update(key, { parts: next.parts })
    })
  }
}
