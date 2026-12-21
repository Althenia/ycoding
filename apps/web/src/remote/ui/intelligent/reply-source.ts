import { createSignal } from "solid-js"
import { AtelierEval } from "@ycoding-ai/remote/atelier"
import type { SessionView } from "../../projection"
import { answerOwner, blockState, updateBlock, type Values } from "./block-state"
import type { AnswerChip } from "./answer-context"
import { schemaOf, type Spec } from "./engine"
import { answerBlocks, answerText } from "./answer"

type Owner = NonNullable<ReturnType<typeof answerOwner>>

export type ReplySource = {
  readonly promptID: string
  readonly owner: Owner
  readonly messageID: string
  readonly ordinal: number
  readonly blockID: string
  readonly revision: number
  readonly title: string
  readonly spec: Spec
  readonly values: Values
  readonly selected?: string
}

const LIMIT = 32
const [sources, setSources] = createSignal<readonly ReplySource[]>([])
const seeded = new Set<string>()

export function captureReplySources(promptID: string, view: SessionView | undefined, chips: readonly AnswerChip[]): readonly ReplySource[] {
  const owner = answerOwner()
  if (!owner || view?.id !== owner.sessionID) return []
  const found = chips.flatMap((chip): readonly ReplySource[] => {
    const text = answerText(view, chip.messageID, chip.ordinal)
    const block = text === undefined ? undefined : answerBlocks(chip.messageID, chip.ordinal, text).find(entry => entry.id === chip.blockID && entry.revision === chip.revision)
    if (!block) return []
    return [{ promptID, owner, messageID: chip.messageID, ordinal: chip.ordinal, blockID: chip.blockID, revision: chip.revision, title: block.spec.title, spec: block.spec,
      values: chip.kind === "scenario" ? { ...chip.values } : {}, selected: chip.kind === "part" ? chip.part : undefined }]
  })
  return found.reduce<readonly ReplySource[]>((merged, entry) => {
    const same = merged.find(item => item.messageID === entry.messageID && item.ordinal === entry.ordinal && item.blockID === entry.blockID && item.revision === entry.revision)
    return same ? merged.map(item => item === same ? { ...item, values: { ...item.values, ...entry.values }, selected: item.selected ?? entry.selected } : item) : [...merged, entry]
  }, [])
}

export function holdReplySources(held: readonly ReplySource[]) {
  if (held.length > 0) setSources(current => [...current, ...held].slice(-LIMIT))
}

export function dropReplySources(promptID: string) {
  setSources(current => current.filter(entry => entry.promptID !== promptID))
}

export function replySource(view: SessionView | undefined, replyID: string, blockID: string): ReplySource | undefined {
  const owner = answerOwner()
  const messages = view?.messages ?? []
  const at = owner && view?.id === owner.sessionID ? messages.findIndex(message => message.id === replyID) : -1
  const prompt = at < 0 ? undefined : messages.slice(0, at).findLast(message => message.kind === "user")
  if (prompt?.kind !== "user") return undefined
  return sources().findLast(entry => entry.promptID === prompt.id && entry.blockID === blockID && entry.messageID !== replyID && entry.owner.accountID === owner?.accountID
    && entry.owner.deviceID === owner.deviceID && entry.owner.sessionID === owner.sessionID && entry.owner.sourceEpoch === view?.sourceEpoch
    && messages.some(message => message.id === entry.messageID))
}

export function carried(source: ReplySource, reply: Spec): { readonly values: Values; readonly selected?: string } {
  const before = AtelierEval.defaults(source.spec)
  const after = AtelierEval.defaults(reply)
  const was = schemaOf(source.spec)
  const now = schemaOf(reply)
  const values = Object.fromEntries(reply.inputs.flatMap(input => {
    const value = source.values[input.id]
    return input.control.type !== "scenario" && value !== undefined && was[input.id] === now[input.id] && after[input.id] === before[input.id] && value !== before[input.id] ? [[input.id, value]] : []
  }))
  const selected = source.selected !== undefined && reply.scene?.parts.some(part => part.id === source.selected || part.group === source.selected) ? source.selected : undefined
  return { values, selected }
}

export function seedFromSource(scope: string, source: ReplySource, reply: Spec) {
  const stored = blockState(scope)
  if (seeded.has(scope) || Object.keys(stored.values).length > 0 || stored.selected !== undefined) return
  seeded.add(scope)
  const next = carried(source, reply)
  if (Object.keys(next.values).length > 0 || next.selected !== undefined) updateBlock(scope, next, true)
}
