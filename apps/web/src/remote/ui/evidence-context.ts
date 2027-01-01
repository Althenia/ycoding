import { batch, createContext, createSignal, onCleanup } from "solid-js"
import { evidencePrompt, type Component } from "@ycoding-ai/remote/atelier"
import { appUpdate } from "../../pwa/update"
import type { RemoteStoreState } from "../store"
import type { ComposerAttachment } from "./composer-attachment"
import type { AtelierViewStore } from "./atelier-view"
import { evidenceAnchor, evidenceAt, evidenceHistory, evidenceIsCurrent, evidenceReference, priorSuccess, resultComponent, type EvidenceItem, type EvidencePick } from "./evidence-model"
import type { Line } from "./evidence-source"
import type { TimelineNode } from "./timeline-model"

type Selection = {
  readonly item: EvidenceItem
  readonly other?: EvidenceItem
  readonly origin?: { readonly sheet: string; readonly attempt: string }
}

type Desk = { readonly selection?: Selection; readonly attached: readonly EvidenceItem[]; readonly open?: boolean; readonly located?: number; readonly followed?: boolean; readonly marks?: ReadonlyMap<EvidenceItem, EvidenceItem> }
const empty: Desk = { attached: [] }

type EvidenceState = Pick<RemoteStoreState, "view" | "activeDeviceID" | "activeSessionID" | "drafts">

export function createEvidenceContext(atelier: AtelierViewStore, state: () => EvidenceState, nodes: () => readonly TimelineNode[], active = () => true) {
  const [desks, setDesks] = createSignal(new Map<string, Desk>())
  const [videoDraft, setVideoDraft] = createSignal<{ readonly add: (scope: string, text: string) => void }>()
  const [imageDraft, setImageDraft] = createSignal<{
    readonly attached: (uri: string) => boolean
    readonly add: (image: ComposerAttachment) => void
  }>()
  const key = () => JSON.stringify([state().activeDeviceID, state().activeSessionID])
  const desk = () => desks().get(key()) ?? empty
  const update = (patch: Partial<Desk>, scope = key()) => setDesks(current => new Map(current).set(scope, { ...(current.get(scope) ?? empty), ...patch }))
  const [follow, setFollow] = createSignal(0)
  const [preparing, setPreparing] = createSignal(false)
  const [warning, warn] = createSignal<{ scope: string; message: string }>()
  const setNotice = (message?: string) => warn(message ? { scope: key(), message } : undefined)
  const notice = () => warning()?.scope === key() ? warning()?.message : undefined
  const selected = () => desk().selection
  const marked = (item: EvidenceItem) => desk().marks?.get(item) ?? item
  const mark = (item: EvidenceItem, pick: EvidencePick) => {
    const selection = selected()
    if (selection?.item !== item && selection?.other !== item) return
    const next = { ...item, pick: pick.line || pick.rows?.length || pick.componentID ? pick : undefined }
    update({ marks: new Map(desk().marks).set(item, next) })
  }
  const attached = () => desk().attached
  const visible = () => desk().open && atelier.view() !== "board" ? selected() : undefined
  const inspecting = () => visible() ?? (desk().located !== undefined && desk().located === atelier.viewEpoch() && atelier.view() === "timeline" ? selected() : undefined)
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
    if (!source || !current(item)) return
    const anchor = evidenceAnchor(source, item)
    if (anchor) atelier.remember(source.id, { anchor })
    atelier.set("focus")
  }
  const inspect = (item: EvidenceItem, sheet?: string) => {
    const prior = selected()
    const same = prior?.item.node.id === item.node.id && prior.item.node.messageID === item.node.messageID && current(prior.item) && current(item)
    const origin = sheet ? { sheet, attempt: item.node.id } : same ? prior?.origin : undefined
    batch(() => {
      const retain = same && !sheet && (!item.pick && !attached().includes(item) || item === marked(prior.item))
      update({ selection: { item: retain ? prior.item : item, origin, other: retain ? prior.other : undefined }, open: true, located: atelier.view() === "timeline" ? desk().located : undefined, marks: retain ? desk().marks : undefined, followed: false })
      setNotice(undefined)
      if (sheet || atelier.view() === "board") focus(item)
    })
  }
  const open = (id: string, messageID?: string, sheet?: string) => {
    const item = evidenceAt(events(), id, messageID)
    if (item) inspect(item, sheet)
  }
  const openComponent = (messageID: string, ordinal: number, component: Component, rows?: readonly number[], line?: Line) => {
    const event = evidenceAt(events(), `reply:${messageID}:${ordinal}`, messageID)
    if (!event) return
    const item = { ...event, pick: { componentID: component.id, rows: rows?.length ? rows : undefined, line } }
    if (JSON.stringify(resultComponent(item)) === JSON.stringify(component)) inspect(item)
  }
  const compare = (other?: EvidenceItem) => {
    const selection = selected()
    if (selection) update({ selection: { ...selection, other }, marks: new Map([[selection.item, marked(selection.item)]]) })
  }
  const close = () => update({ open: false })
  const clear = () => update({ selection: undefined, open: false, located: undefined, marks: undefined, followed: false })
  const followed = () => desk().followed && selected()
  const revisit = () => update({ open: true, followed: false })
  const back = () => {
    const selection = selected()
    const origin = selection?.origin
    if (!origin || !selection.item.node.messageID) return false
    const message = selection.item.node.messageID
    const from = key()
    update({ open: false, located: undefined, followed: false })
    atelier.set("board")
    let frames = 0
    let seenBoard = false
    const restore = () => {
      if (key() !== from || desk().open) return
      if (atelier.view() !== "board") {
        if (!seenBoard && typeof requestAnimationFrame === "function" && frames++ < 30) {
          requestAnimationFrame(restore)
        }
        return
      }
      seenBoard = true
      const sheet = document.querySelector<HTMLElement>(`:is(.board-sheet, .phone-board > div)[data-sheet-id="${CSS.escape(origin.sheet)}"]`)
      if (!sheet && typeof requestAnimationFrame === "function" && frames++ < 30) {
        requestAnimationFrame(restore)
        return
      }
      const target = current(selection.item) && sheet?.querySelector<HTMLElement>(`[data-attempt="${CSS.escape(origin.attempt)}"][data-attempt-message="${CSS.escape(message)}"]`) || sheet || document.querySelector<HTMLElement>('.atelier-tabs [aria-selected="true"]')
      target?.focus({ preventScroll: true })
      target?.scrollIntoView({ block: "nearest", inline: "nearest" })
      if (target && target !== sheet && sheet) requestAnimationFrame(() => {
        if (document.activeElement !== target || !target.isConnected) return
        const map = document.querySelector(".canvas__map")?.getBoundingClientRect()
        const box = target.getBoundingClientRect()
        if (map?.height && box.right > map.left && box.bottom > map.top && box.top < map.bottom) {
          sheet.closest(".workspace__scroll")?.scrollBy({ top: box.bottom - map.top + 4, behavior: "instant" })
        }
      })
    }
    queueMicrotask(restore)
    return true
  }
  const attach = (items: readonly EvidenceItem[]) => {
    if (!items.length || items.some(item => !current(item) || !evidenceReference(item))) return false
    if (attached().some(ref => !current(ref) && items.some(item => item.node.messageID === ref.node.messageID && item.node.id === ref.node.id))) {
      setNotice("Remove the stale reference before attaching a different revision.")
      return false
    }
    const unique = new Map<string, EvidenceItem>()
    for (const item of [...attached(), ...items]) {
      const id = JSON.stringify([item.node.messageID, item.node.id])
      const prior = unique.get(id)
      if (prior && evidenceReference(prior)?.source !== evidenceReference(item)?.source) {
        setNotice("Remove the attached selection before replacing it with another from this event.")
        return false
      }
      unique.set(id, prior ?? item)
    }
    if (unique.size > 8) { setNotice("Remove a reference before attaching more than eight."); return false }
    update({ attached: [...unique.values()], open: false, located: undefined })
    setNotice(undefined)
    return true
  }
  const remove = (item: EvidenceItem) => {
    update({ attached: attached().filter(entry => entry !== item) })
    setNotice(undefined)
  }
  const submit = async (session: string, draft: string, send: (text: string, evidenceCurrent?: () => boolean) => Promise<boolean>) => {
    const refs = attached()
    if (!refs.length) return send(draft)
    if (preparing() || session !== state().activeSessionID) return false
    const from = key()
    const revision = state().drafts[session]
    const evidenceCurrent = () => key() === from && refs.every(item => current(item) && !!evidenceReference(item))
    const valid = () => attached() === refs && state().drafts[session] === revision && evidenceCurrent()
    if (!valid()) return false
    setPreparing(true)
    try {
      const resident = events().flatMap(item => {
        const ref = refs.find(entry => entry.node.id === item.node.id && entry.node.messageID === item.node.messageID)
        return ref ? evidenceReference({ ...item, pick: ref.pick }) ?? [] : []
      })
      const text = await evidencePrompt(session, draft, refs.flatMap(item => evidenceReference(item) ?? []), resident)
      if (!valid() || !text) {
        if (from === key()) setNotice("Could not verify the recorded context. Review or remove the references and try again.")
        return false
      }
      if (!await send(text, evidenceCurrent)) return false
      const sent = desks().get(from)
      if (sent?.attached === refs) update({ attached: [], open: false, located: undefined, followed: !!sent.selection }, from)
      if (from === key() && sent?.attached === refs) {
        setNotice(undefined)
        atelier.remember(session, { anchor: undefined, origin: undefined })
        atelier.set("focus")
        setFollow(value => value + 1)
      }
      return true
    } finally { setPreparing(false) }
  }
  const locate = (phone = false) => batch(() => {
    atelier.set("timeline")
    if (phone) update({ open: false, located: atelier.viewEpoch() })
  })
  return { open, openComponent, inspect, compare, close, clear, back, mark, marked, attach, remove, attached, submit, follow, followed, revisit, preparing, current, visible, inspecting, selected, events, previous, notice,
    locate, focus, imageDraft, setImageDraft, videoDraft, setVideoDraft, active, timeline: () => atelier.view() === "timeline" }
}

export type EvidenceContextValue = ReturnType<typeof createEvidenceContext>
export const EvidenceContext = createContext<EvidenceContextValue>()
