import { batch, createContext, createSignal, onCleanup } from "solid-js"
import { evidencePrompt } from "@ycoding-ai/remote/atelier"
import { appUpdate } from "../../pwa/update"
import type { RemoteStoreState } from "../store"
import type { AtelierViewStore } from "./atelier-view"
import { evidenceAnchor, evidenceAt, evidenceHistory, evidenceIsCurrent, evidenceReference, priorSuccess, type EvidenceItem } from "./evidence-model"
import type { TimelineNode } from "./timeline-model"

type Selection = {
  readonly item: EvidenceItem
  readonly other?: EvidenceItem
  readonly origin?: { readonly sheet: string; readonly attempt: string }
}

type Desk = { readonly selection?: Selection; readonly attached: readonly EvidenceItem[]; readonly open?: boolean }
const empty: Desk = { attached: [] }

type EvidenceState = Pick<RemoteStoreState, "view" | "activeDeviceID" | "activeSessionID" | "drafts">

export function createEvidenceContext(atelier: AtelierViewStore, state: () => EvidenceState, nodes: () => readonly TimelineNode[]) {
  const [desks, setDesks] = createSignal(new Map<string, Desk>())
  const key = () => JSON.stringify([state().activeDeviceID, state().activeSessionID])
  const desk = () => desks().get(key()) ?? empty
  const update = (patch: Partial<Desk>) => setDesks(current => new Map(current).set(key(), { ...desk(), ...patch }))
  const [follow, setFollow] = createSignal(0)
  const [preparing, setPreparing] = createSignal(false)
  const [notice, setNotice] = createSignal<string>()
  const selected = () => desk().selection
  const attached = () => desk().attached
  const visible = () => desk().open && atelier.view() !== "board" ? selected() : undefined
  const view = () => state().view?.id === state().activeSessionID ? state().view : undefined
  let inventory: { readonly source: EvidenceState["view"]; readonly rows: readonly TimelineNode[]; readonly items: readonly EvidenceItem[] } | undefined
  const events = () => {
    const source = view()
    if (!source) return []
    const rows = nodes()
    if (inventory?.source !== source || inventory.rows !== rows) inventory = { source, rows, items: evidenceHistory(source, rows) }
    return inventory.items
  }
  const current = (item: EvidenceItem) => evidenceIsCurrent(item, events())
  const previous = () => {
    const item = selected()?.item
    return item && current(item) ? priorSuccess(events(), item) : undefined
  }
  onCleanup(appUpdate.holdWhile(() => [...desks().values()].some(entry => entry.attached.length > 0)))
  const focus = (item: EvidenceItem) => {
    const source = view()
    if (!source) return
    const anchor = evidenceAnchor(source, item)
    if (anchor) atelier.remember(source.id, { anchor })
    atelier.set("focus")
  }
  const inspect = (item: EvidenceItem, sheet?: string) => {
    const prior = selected()
    const same = prior?.item.node.id === item.node.id && prior.item.node.messageID === item.node.messageID && current(prior.item)
    const origin = sheet ? { sheet, attempt: item.node.id } : same ? prior?.origin : undefined
    batch(() => {
      update({ selection: { item, origin, other: same && !sheet ? prior?.other : undefined }, open: true })
      setNotice(undefined)
      if (sheet || atelier.view() === "board") focus(item)
    })
  }
  const open = (id: string, messageID?: string, sheet?: string) => {
    const item = evidenceAt(events(), id, messageID)
    if (item) inspect(item, sheet)
  }
  const compare = (other?: EvidenceItem) => {
    const selection = selected()
    if (selection) update({ selection: { ...selection, other } })
  }
  const close = () => update({ open: false })
  const clear = () => update({ selection: undefined, open: false })
  const back = () => {
    const origin = selected()?.origin
    if (!origin) return false
    const from = key()
    close()
    atelier.set("board")
    queueMicrotask(() => {
      if (key() !== from || atelier.view() !== "board") return
      const sheet = document.querySelector<HTMLElement>(`.board-sheet[data-sheet-id="${CSS.escape(origin.sheet)}"]`)
      const target = sheet?.querySelector<HTMLElement>(`[data-attempt="${CSS.escape(origin.attempt)}"]`) ?? sheet
      target?.focus({ preventScroll: true })
    })
    return true
  }
  const attach = (items: readonly EvidenceItem[]) => {
    if (items.some(item => !current(item) || !evidenceReference(item))) return false
    if (attached().some(ref => !current(ref) && items.some(item => item.node.messageID === ref.node.messageID && item.node.id === ref.node.id))) {
      setNotice("Remove the stale reference before attaching a different revision.")
      return false
    }
    const unique = new Map([...attached(), ...items].map(item => [JSON.stringify([item.node.messageID, item.node.id]), item]))
    if (unique.size > 8) { setNotice("Remove a reference before attaching more than eight."); return false }
    update({ attached: [...unique.values()], open: false })
    setNotice(undefined)
    return true
  }
  const remove = (item: EvidenceItem) => {
    update({ attached: attached().filter(entry => entry !== item) })
    setNotice(undefined)
  }
  const submit = async (session: string, draft: string, send: (text: string) => Promise<boolean>) => {
    const refs = attached()
    if (!refs.length) return send(draft)
    if (preparing() || session !== state().activeSessionID) return false
    const from = key()
    const revision = state().drafts[session]
    const valid = () => key() === from && attached() === refs && state().drafts[session] === revision && refs.every(item => current(item) && !!evidenceReference(item))
    if (!valid()) return false
    setPreparing(true)
    try {
      const text = await evidencePrompt(session, draft, refs.flatMap(item => evidenceReference(item) ?? []), events().flatMap(item => refs.some(ref => ref.node.id === item.node.id) ? evidenceReference(item) ?? [] : []))
      if (!valid() || !text) {
        if (from === key()) setNotice("Could not verify the recorded context. Review or remove the references and try again.")
        return false
      }
      if (!await send(text)) return false
      if (from === key() && attached() === refs) {
        setNotice(undefined)
        update({ attached: [], open: false })
        atelier.remember(session, { anchor: undefined, origin: undefined })
        atelier.set("focus")
        setFollow(value => value + 1)
      }
      return true
    } finally { setPreparing(false) }
  }
  return { open, inspect, compare, close, clear, back, attach, remove, attached, submit, follow, preparing, current, visible, selected, events, previous, notice,
    locate: () => atelier.set("timeline"), focus, timeline: () => atelier.view() === "timeline" }
}

export type EvidenceContextValue = ReturnType<typeof createEvidenceContext>
export const EvidenceContext = createContext<EvidenceContextValue>()
