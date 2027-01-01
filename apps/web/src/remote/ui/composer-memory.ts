import { batch, createContext, createEffect, createSignal, on, onCleanup, useContext } from "solid-js"
import { appUpdate } from "../../pwa/update"
import { catalogKey, type CatalogTarget } from "../catalog"
import { useRemote } from "../context"
import type { ModelRefView } from "../projection"
import { attachmentLimit, encodeAttachment, type ComposerAttachment } from "./composer-attachment"
import { createDraftRevisions, createSelectionSlots, modelSelectionKey, type MentionPart } from "./composer-logic"
import type { CollapsedPaste } from "./paste-collapse"

export type ComposerContext = {
  readonly agent?: string
  readonly attachments: readonly ComposerAttachment[]
  readonly parts: readonly MentionPart[]
  readonly delivery?: "queue" | "steer"
  readonly dismissedHint?: string
}
export type DraftSnapshot = { readonly text: string; readonly context: ComposerContext; readonly pastes: readonly CollapsedPaste[] }
type LandingTarget = Extract<CatalogTarget, { workspaceID: string }> | undefined
type ShelfItem = DraftSnapshot & { readonly id: string; readonly key: string }
const empty: ComposerContext = { attachments: [], parts: [] }
const noPastes: readonly CollapsedPaste[] = []

function without<T>(source: Record<string, T>, keys: ReadonlySet<string>) {
  if (![...keys].some(key => Object.hasOwn(source, key))) return source
  return Object.fromEntries(Object.entries(source).filter(([key]) => !keys.has(key)))
}

export function createComposerMemory() {
  const remote = useRemote()
  const contexts = createSignal<Record<string, ComposerContext>>({})
  const models = createSignal<Record<string, ModelRefView>>({})
  const forced = createSignal<Record<string, { readonly revision: number }>>({})
  const pastes = createSignal<Record<string, readonly CollapsedPaste[]>>({})
  const [landing, setLanding] = createSignal<Record<string, string>>({})
  const [repository, setRepository] = createSignal("")
  let creation: { target: LandingTarget; draft: DraftSnapshot } | undefined
  const [shelf, setShelf] = createSignal<readonly ShelfItem[]>([])
  const receipts = new Map<string, DraftSnapshot>()
  const mutations = remote.select(state => state.mutations)
  createEffect(on(mutations, active => {
    if (!receipts.size) return
    const retained = new Set(active.map(item => item.id))
    for (const id of receipts.keys()) if (!retained.has(id)) receipts.delete(id)
  }))
  const [submitting, setSubmitting] = createSignal<ReadonlySet<string>>(new Set())
  const [reads, setReads] = createSignal<readonly { readonly key: string; readonly files: readonly File[] }[]>([])
  const [issues, setIssues] = createSignal<Record<string, string>>({})
  const slots = createSelectionSlots()
  const revisions = createDraftRevisions()
  const owner = remote.select(s => s.owner?.id)
  const device = remote.select(s => s.activeDeviceID)
  const generation = remote.select(s => s.generation)
  const scope = (target?: CatalogTarget) => JSON.stringify([target ? catalogKey(target) : "landing", device(), owner()])
  const context = (key: string) => contexts[0]()[key] ?? empty
  const update = (key: string, patch: Partial<ComposerContext>) => contexts[1](items => ({ ...items, [key]: { ...(items[key] ?? empty), ...patch } }))
  const reading = (key: string) => reads().some(read => read.key === key)
  const issue = (key: string) => issues()[key]
  const report = (key: string, message?: string) => setIssues(items => {
    if (items[key] === message) return items
    return message ? { ...items, [key]: message } : without(items, new Set([key]))
  })
  const addFiles = async (key: string, files: readonly File[]) => {
    if (!key || !files.length) return false
    const waiting = reads().flatMap(read => read.key === key ? read.files : [])
    const error = attachmentLimit([...context(key).attachments, ...waiting, ...files])
    if (error) { report(key, error); return false }
    const ticket = { key, files }
    setReads(items => [...items, ticket])
    report(key)
    const result = await Promise.all(files.map(encodeAttachment)).then(items => ({ items }), (cause: unknown) => ({
      error: cause instanceof Error ? cause.message : "Could not read the attachment.",
    }))
    if (!reads().includes(ticket)) return false
    return batch(() => {
      setReads(items => items.filter(read => read !== ticket))
      if ("error" in result) { report(key, result.error); return false }
      const attachments = [...context(key).attachments, ...result.items]
      const invalid = attachmentLimit(attachments)
      if (invalid) { report(key, invalid); return false }
      update(key, { attachments })
      return true
    })
  }
  const text = (target?: CatalogTarget) => target && "sessionID" in target ? remote.state().drafts[target.sessionID] ?? "" : landing()[scope(target)] ?? ""
  const write = (target: CatalogTarget | undefined, next: string) => {
    if (target && "sessionID" in target) {
      if (target.sessionID !== remote.state().activeSessionID) return
      revisions.edit(target.sessionID)
      remote.store.setDraft(target.sessionID, next)
      return
    }
    const key = scope(target)
    setLanding(current => current[key] === next ? current : { ...current, [key]: next })
  }
  const snapshot = (target?: CatalogTarget): DraftSnapshot => {
    const key = scope(target)
    return { text: text(target), context: context(key), pastes: pastes[0]()[key] ?? noPastes }
  }
  const replace = (target: CatalogTarget | undefined, draft?: DraftSnapshot) => {
    const key = scope(target)
    batch(() => {
      setReads(items => items.filter(read => read.key !== key))
      report(key)
      write(target, draft?.text ?? "")
      contexts[1](items => ({ ...items, [key]: draft?.context ?? empty }))
      pastes[1](items => ({ ...items, [key]: draft?.pastes ?? noPastes }))
      const end = draft?.text.length ?? 0
      slots.park(key, end, end)
    })
  }
  const chooseRepository = (id: string) => {
    if (creation || id === repository()) return
    batch(() => {
      const key = scope()
      if (context(key).agent || context(key).parts.length) update(key, { agent: undefined, parts: [] })
      setRepository(id)
    })
  }
  const moveLanding = (from: LandingTarget, to: LandingTarget) => {
    const before = scope(from)
    const after = scope(to)
    if (creation || before === after || submitting().has(before) || submitting().has(after)) return
    const source = snapshot(from)
    const destination = snapshot(to)
    if (reading(after) || destination.text || destination.pastes.length || destination.context.attachments.length || destination.context.agent) return
    if (!source.text && !source.pastes.length && !source.context.attachments.length) return
    const selection = slots.recall(before, source.text)
    const model = models[0]()[before]
    batch(() => {
      replace(from)
      replace(to, { ...source, context: { attachments: source.context.attachments, parts: [] } })
      if (selection) slots.park(after, selection.start, selection.end, selection.direction)
      if (model) models[1](current => ({ ...without(current, new Set([before])), [after]: model }))
    })
  }
  const beginCreation = (target: LandingTarget) => {
    creation = { target, draft: snapshot(target) }
    return creation
  }
  const finishCreation = (attempt = creation) => {
    if (!attempt || attempt !== creation) return
    creation = undefined
    const current = snapshot(attempt.target)
    if (current.text !== attempt.draft.text || current.context !== attempt.draft.context || current.pastes !== attempt.draft.pastes) return
    batch(() => {
      replace(attempt.target)
      models[1](current => without(current, new Set([scope(attempt.target)])))
      if (!attempt.target) setRepository("")
    })
  }
  const stash = (target: CatalogTarget | undefined, draft: DraftSnapshot) => {
    if (shelf().length >= 24) return false
    setShelf(items => [{ text: draft.text, context: draft.context, pastes: draft.pastes, key: scope(target), id: crypto.randomUUID() }, ...items])
    return true
  }
  const drop = (id: string) => setShelf(items => items.filter(item => item.id !== id))
  const reserve = (key: string) => {
    if (submitting().has(key)) return undefined
    setSubmitting(items => new Set(items).add(key))
    return () => setSubmitting(items => {
      const next = new Set(items)
      next.delete(key)
      return next
    })
  }
  createEffect(on([owner, device], (next, previous) => {
    if (!previous || next[0] === previous[0] && next[1] === previous[1]) return
    contexts[1]({})
    pastes[1]({})
    setReads([])
    setIssues({})
    setLanding({})
    setRepository("")
    creation = undefined
    setShelf([])
    receipts.clear()
    slots.clear()
  }))
  createEffect(on([owner, device, generation], () => {
    models[1]({})
    forced[1]({})
  }))
  createEffect(on(remote.select(s => s.deletedSessionIDs), ids => {
    if (!ids?.length) return
    const keys = new Set(ids.map(sessionID => scope({ sessionID })))
    const selections = new Set(ids.flatMap(sessionID => modelSelectionKey({ sessionID }, device(), generation()) ?? []))
    contexts[1](items => without(items, keys))
    pastes[1](items => without(items, keys))
    setReads(items => items.filter(read => !keys.has(read.key)))
    setIssues(items => without(items, keys))
    models[1](items => without(items, selections))
    forced[1](items => without(items, selections))
    setShelf(items => items.filter(item => !keys.has(item.key)))
    for (const key of keys) slots.forget(key)
  }))
  const unsaved = () => shelf().length > 0 || submitting().size > 0 || reads().length > 0 || Object.values(landing()).some(item => item.trim()) ||
    Object.values(contexts[0]()).some(item => item.attachments.length) || Object.values(pastes[0]()).some(items => items.length)
  onCleanup(appUpdate.holdWhile(unsaved))
  return { contexts, models, forced, pastes, slots, revisions, scope, context, update, text, write, snapshot, replace, shelf, stash, drop, reserve, submitting, unsaved, receipts,
    reading, issue, report, addFiles, repository, chooseRepository, moveLanding, beginCreation, finishCreation, dismissCreation: () => { creation = undefined } }
}

export type ComposerMemory = ReturnType<typeof createComposerMemory>
export const ComposerMemoryContext = createContext<ComposerMemory>()
export function useComposerMemory() {
  return useContext(ComposerMemoryContext) ?? createComposerMemory()
}
