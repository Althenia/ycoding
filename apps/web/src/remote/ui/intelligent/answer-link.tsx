import { Show, createEffect, createSignal, onCleanup, onMount, untrack } from "solid-js"
import { Icon } from "../../../ui/icon"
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

function reveal(target: AnswerTarget) {
  const deadline = performance.now() + 5_000
  const step = () => {
    const element = document.querySelector<HTMLElement>(`[data-message-id="${CSS.escape(target.messageID)}"] [data-block="${CSS.escape(target.blockID)}"][data-answer-ordinal="${target.part}"]`)
    if (!element) {
      if (performance.now() < deadline) requestAnimationFrame(step)
      return
    }
    document.querySelectorAll("[data-linked]").forEach(other => other.removeAttribute("data-linked"))
    element.setAttribute("data-linked", "")
    element.tabIndex = -1
    element.scrollIntoView({ block: "center", behavior: "instant" })
    element.focus({ preventScroll: true })
  }
  requestAnimationFrame(step)
}

export function connectAnswers(options: {
  readonly state: () => RemoteStoreState
  readonly atelier: AtelierViewStore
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
    const parsed = parseAnswerLink(hash)
    setNotice(parsed ? undefined : "This answer link is invalid. Open it again from the terminal.")
    setTarget(parsed)
    if (parsed) options.open(parsed.deviceID, parsed.sessionID)
  }
  onMount(take)
  window.addEventListener("hashchange", take)
  onCleanup(() => window.removeEventListener("hashchange", take))
  createEffect(() => {
    const wanted = target()
    if (!wanted) return
    if (options.routeError() !== undefined) {
      setTarget(undefined)
      return
    }
    const state = options.state()
    if (state.activeDeviceID !== wanted.deviceID || state.activeSessionID !== wanted.sessionID) return
    if (state.history === undefined) {
      if (state.notice !== undefined) setTarget(undefined)
      return
    }
    const view = state.view
    if (view?.id !== wanted.sessionID) return
    setTarget(undefined)
    const text = answerText(view, wanted.messageID, wanted.part)
    const found = text !== undefined && answerBlocks(wanted.messageID, wanted.part, text).some(block => block.id === wanted.blockID)
    const row = found ? transcriptRows(view.messages, view.guardrailDecisions ?? []).find(entry => entry.kind === "message" && entry.message.id === wanted.messageID &&
      entry.message.kind === "assistant" && entry.message.parts.some(part => part.kind === "text" && part.ordinal === wanted.part)) : undefined
    if (!row) {
      setNotice(UNAVAILABLE)
      return
    }
    untrack(() => {
      options.atelier.remember(wanted.sessionID, { anchor: { top: 0, key: row.id } })
      options.atelier.set("focus")
    })
    reveal(wanted)
  })
}

export function AnswerLinkNotice() {
  return <Show when={notice()}>{message =>
    <p class="notice-strip" role="status"><Icon name="alert" size={16} /><span class="notice-strip__body">{message()}</span>
      <button type="button" class="button button--ghost button--icon" aria-label="Dismiss" onClick={() => setNotice(undefined)}><Icon name="close" size={16} /></button></p>}
  </Show>
}
