import { Show, createEffect, createSignal, on, onCleanup, onMount, untrack } from "solid-js"
import { Icon } from "../../../ui/icon"
import type { readSessionSearch } from "../../alert"
import type { RemoteStoreState } from "../../store"
import type { AtelierViewStore } from "../atelier-view"
import { transcriptRows } from "../transcript-rows"
import { answerBlocks, answerText } from "./answer"
import { setAnswerOwner } from "./block-state"
import { setMeshSource } from "./mesh-artifact"
import { useRemote } from "../../context"

export type AnswerTarget = { readonly deviceID: string; readonly sessionID: string; readonly messageID: string; readonly part: number; readonly blockID: string }

const PREFIX = "#answer="
const UNAVAILABLE = "This answer is not available on this device."
const [notice, setNotice] = createSignal<string>()

function decodeSegment(segment: string): string | undefined {
  if (/%(?![0-9A-Fa-f]{2})/.test(segment)) return undefined
  const bytes = [...segment.matchAll(/%([0-9A-Fa-f]{2})|[^%]+/g)].flatMap(match => match[1] ? [Number.parseInt(match[1], 16)] : [...new TextEncoder().encode(match[0])])
  return new TextDecoder("utf-8", { ignoreBOM: true }).decode(new Uint8Array(bytes))
}

export function parseAnswerLink(hash: string): AnswerTarget | undefined {
  if (!hash.startsWith(PREFIX)) return undefined
  const segments = hash.slice(PREFIX.length).split("/").map(decodeSegment)
  if (segments.length !== 5 || segments.some(segment => !segment)) return undefined
  const part = segments[3]!
  if (!/^\d{1,6}$/.test(part)) return undefined
  return { deviceID: segments[0]!, sessionID: segments[1]!, messageID: segments[2]!, part: Number(part), blockID: segments[4]! }
}

function answerRow(state: RemoteStoreState, target: AnswerTarget) {
  const view = state.view
  if (view?.id !== target.sessionID) return undefined
  const text = answerText(view, target.messageID, target.part)
  if (text === undefined || !answerBlocks(target.messageID, target.part, text).some(block => block.id === target.blockID)) return undefined
  return transcriptRows(view.messages, view.guardrailDecisions ?? [], [], false, state.history?.gap).find(entry =>
    entry.kind === "message" && entry.message.id === target.messageID && entry.message.kind === "assistant" &&
    entry.message.parts.some(part => part.kind === "text" && part.ordinal === target.part))?.id
}

export function connectAnswers(options: {
  readonly state: () => RemoteStoreState
  readonly atelier: AtelierViewStore
  readonly requested: () => ReturnType<typeof readSessionSearch>
  readonly routeError: () => string | undefined
  readonly open: (deviceID: string, sessionID: string) => void
}) {
  const [target, setTarget] = createSignal<AnswerTarget>()
  const store = useRemote().store
  createEffect(() => {
    const state = options.state()
    const sessionID = state.view?.id
    setAnswerOwner(state.owner && state.activeDeviceID && sessionID ? { accountID: state.owner.id, deviceID: state.activeDeviceID, sessionID, sourceEpoch: state.view?.sourceEpoch } : undefined)
    setMeshSource(state.activeDeviceID && sessionID ? { deviceID: state.activeDeviceID, sessionID, resolve: store.resolveArtifact, read: store.readArtifact } : undefined)
  })
  const take = () => {
    const hash = window.location.hash
    if (!hash.startsWith(PREFIX)) return
    window.history.replaceState(window.history.state, "", `${window.location.pathname}${window.location.search}`)
    document.querySelectorAll(".intelligent-block[data-linked]").forEach(block => block.removeAttribute("data-linked"))
    const parsed = parseAnswerLink(hash)
    setNotice(parsed ? undefined : "This answer link is invalid. Open it again from the terminal.")
    if (parsed) options.open(parsed.deviceID, parsed.sessionID)
    setTarget(parsed)
  }
  onMount(take)
  window.addEventListener("hashchange", take)
  onCleanup(() => {
    window.removeEventListener("hashchange", take)
    setNotice(undefined)
  })
  createEffect(on(target, wanted => {
    if (!wanted) return
    let landed = false
    let reading: RemoteStoreState["history"]
    let frame: number | undefined
    let started = false
    let cancelled = false
    onCleanup(() => {
      cancelled = true
      if (frame !== undefined) cancelAnimationFrame(frame)
      if (reading && reading === store.state().history) store.cancelHistoryJump()
    })
    const unavailable = () => {
      setTarget(undefined)
      setNotice(UNAVAILABLE)
    }
    const open = async () => {
      started = true
      const state = store.state()
      const fence = store.selectionFence()
      const owns = () => {
        const current = store.state()
        return !cancelled && target() === wanted && store.selectionFence() === fence && current.generation === state.generation &&
          current.owner?.id === state.owner?.id && current.activeDeviceID === wanted.deviceID &&
          current.activeSessionID === wanted.sessionID && current.view?.id === wanted.sessionID && current.view.sourceEpoch === state.view?.sourceEpoch
      }
      if (!state.view?.messages.some(message => message.id === wanted.messageID)) {
        if (!state.history?.before && !state.history?.gap) return unavailable()
        const page = store.openHistoryAt(wanted.messageID)
        reading = store.state().history
        const found = await page
        reading = undefined
        if (!owns()) return
        if (!found) return unavailable()
      }
      const key = answerRow(store.state(), wanted)
      if (!key) return unavailable()
      const selector = `ol.transcript > [data-message-id="${CSS.escape(key)}"] .intelligent-block[data-block="${CSS.escape(wanted.blockID)}"][data-answer-ordinal="${wanted.part}"]`
      const element = () => document.querySelector<HTMLElement>(selector)
      options.atelier.remember(wanted.sessionID, { anchor: {
        top: 0, key,
        get offset() {
          const block = element()
          const row = block?.closest<HTMLElement>("[data-message-id]")
          if (!block || !row) return 0
          return row.getBoundingClientRect().top - block.getBoundingClientRect().top + Number.parseFloat(getComputedStyle(block).scrollMarginBlockStart)
        },
      } })
      options.atelier.set("focus", true)
      const deadline = performance.now() + 5_000
      const reveal = () => {
        if (!owns() || options.atelier.view() !== "focus") return
        const block = element()
        if (!block?.checkVisibility() || block.closest("[inert]")) {
          if (performance.now() >= deadline) return unavailable()
          frame = requestAnimationFrame(reveal)
          return
        }
        block.scrollIntoView({ block: "start", behavior: "instant" })
        block.tabIndex = -1
        block.focus({ preventScroll: true })
        block.setAttribute("data-linked", "")
        setTarget(undefined)
      }
      frame = requestAnimationFrame(reveal)
    }
    createEffect(() => {
      const page = options.requested()
      if (page?.deviceID !== wanted.deviceID || page.sessionID !== wanted.sessionID) {
        if (landed) setTarget(undefined)
        return
      }
      landed = true
      const state = options.state()
      const selected = state.activeDeviceID === wanted.deviceID && state.activeSessionID === wanted.sessionID
      if (options.routeError() !== undefined || started && !selected) {
        setTarget(undefined)
        return
      }
      if (started || !selected) return
      if (!state.history || !state.live?.verified) {
        if (state.live?.status === "unavailable" || state.live?.cause) setTarget(undefined)
        return
      }
      if (state.view?.id !== wanted.sessionID || state.view.requestsStatus === undefined) return
      untrack(() => void open())
    })
  }))
}

export function AnswerLinkNotice() {
  return <Show when={notice()}>{message =>
    <p class="notice-strip" role="status"><Icon name="alert" size={16} /><span class="notice-strip__body">{message()}</span>
      <button type="button" class="button button--ghost button--icon" aria-label="Dismiss" onClick={() => setNotice(undefined)}><Icon name="close" size={16} /></button></p>}
  </Show>
}
