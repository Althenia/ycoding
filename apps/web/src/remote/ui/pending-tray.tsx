import { For, Show, createEffect, createMemo, createSignal, on, onCleanup, onMount, type JSX } from "solid-js"
import { Icon } from "../../ui/icon"
import { useRemote } from "../context"
import { draftWithEditedMessage, pendingTrayItems } from "../view-model"
import { PendingPreview } from "./pending-preview"
import { claimSessionToolJump, onSessionToolScreen, sessionToolPrerequisite } from "./session-tool-nav"
import "./pending-tray.css"

export function PendingTray(): JSX.Element {
  const remote = useRemote()
  const items = createMemo(() => pendingTrayItems(
    remote.state().view?.messages ?? [],
    new Set(remote.state().mutations.filter((mutation) => mutation.kind === "prompt" || mutation.kind === "command").map((mutation) => mutation.id)),
  ))
  const [expanded, setExpanded] = createSignal(false)
  const [busy, setBusy] = createSignal<string>()
  const [note, setNote] = createSignal<string>()
  const [editing, setEditing] = createSignal<{ id: string; expectedRevision: number; original: string }>()
  const [text, setText] = createSignal("")
  const [submitted, setSubmitted] = createSignal(false)
  let field: HTMLTextAreaElement | undefined
  let opener: HTMLElement | undefined
  const editable = (id: string) => {
    const state = remote.state()
    if (!state.activeSessionID || state.view?.id !== state.activeSessionID || state.mutations.some(mutation => mutation.id === id && (mutation.kind === "prompt" || mutation.kind === "command"))) return undefined
    const message = state.view.messages.find(entry => entry.id === id)
    if (message?.kind !== "user" || message.state !== "pending" || message.editRevision === undefined) return undefined
    return { id, expectedRevision: message.editRevision, original: message.text }
  }
  const begin = (id: string) => {
    const target = editable(id)
    if (!target || busy() !== undefined) return
    if (!editing()) {
      clearTimeout(clear)
      setNote(undefined)
      opener = document.activeElement instanceof HTMLElement ? document.activeElement : undefined
      setSubmitted(false)
      setText(target.original)
      setEditing(target)
    }
    queueMicrotask(() => { if (editing()) field?.focus() })
  }
  const finish = () => {
    if (busy() !== undefined) return
    setEditing(undefined)
    setText("")
    setNote(undefined)
    queueMicrotask(() => (opener?.isConnected ? opener : tray?.querySelector<HTMLButtonElement>(".pending-tray__toggle"))?.focus({ preventScroll: true }))
  }
  const stale = () => {
    const target = editing()
    if (!target) return false
    const current = editable(target.id)
    return !current || current.expectedRevision !== target.expectedRevision || current.original !== target.original
  }
  const save = async () => {
    const target = editing()
    if (!target || stale() || submitted() || busy() !== undefined || !text().trim() || target.original === text()) return
    setSubmitted(true)
    const owner = revision
    setBusy(target.id)
    setNote(undefined)
    const result = await remote.store.editPendingInput(target.id, target.expectedRevision, text())
    if (owner !== revision || target !== editing()) return
    setBusy(undefined)
    if (result === undefined) { finish(); return }
    setNote(result)
    field?.focus()
  }
  let tray: HTMLElement | undefined
  let clear: ReturnType<typeof setTimeout> | undefined
  onCleanup(() => clearTimeout(clear))
  const source = remote.select(state => JSON.stringify([state.activeDeviceID, state.generation, state.activeSessionID, state.view?.sourceEpoch]))
  let revision = 0
  createEffect(on(source, () => {
    revision++
    setEditing(undefined)
    setText("")
    clearTimeout(clear)
    setExpanded(false)
    setNote(undefined)
    setBusy(undefined)
  }, { defer: true }))
  onCleanup(() => { revision++ })
  onMount(() => {
    const requested = (event: Event) => {
      if (!(event instanceof CustomEvent) || !event.detail || tray?.closest("[inert]")) return
      const state = remote.state()
      const target = event.detail
      if (target.sessionID === state.activeSessionID && target.deviceID === state.activeDeviceID && target.generation === state.generation &&
        target.epoch === state.view?.sourceEpoch && editable(target.id)?.expectedRevision === target.editRevision) begin(target.id)
    }
    window.addEventListener("ycoding:edit-pending", requested)
    onCleanup(() => window.removeEventListener("ycoding:edit-pending", requested))
    const stop = onSessionToolScreen(75, (event) => {
      if (!claimSessionToolJump(event)) return
      clearTimeout(clear)
      if (editing()) { field?.focus(); return }
      if (items().length === 0) {
        setNote(sessionToolPrerequisite(75))
        clear = setTimeout(() => setNote(undefined), 6_000)
        return
      }
      setNote(undefined)
      setExpanded(true)
      const owner = revision
      queueMicrotask(() => {
        if (owner !== revision || !expanded()) return
        tray?.querySelector<HTMLButtonElement>("#pending-tray-list button, .pending-tray__toggle")?.focus({ preventScroll: true })
      })
    })
    onCleanup(stop)
  })
  const act = async (kind: "remove" | "steer", id: string) => {
    if (remote.state().view?.id !== remote.state().activeSessionID || busy() !== undefined || !items().some(item => item.id === id)) return
    const owner = revision
    setBusy(id)
    setNote(undefined)
    clearTimeout(clear)
    const result = await remote.store.settlePendingInput(kind, id)
    if (owner !== revision) return
    setBusy(undefined)
    setNote(result)
    if (result !== undefined) clear = setTimeout(() => setNote(undefined), 6_000)
  }
  const copy = (id: string) => {
    const state = remote.state()
    const sessionID = state.activeSessionID
    if (!sessionID || state.view?.id !== sessionID || busy() !== undefined || !items().some(item => item.id === id)) return
    const message = state.view.messages.find(entry => entry.id === id)
    if (message?.kind !== "user") return
    clearTimeout(clear)
    if (!message.text.trim()) {
      setNote("This queued message has no text to copy.")
      return
    }
    remote.store.setDraft(sessionID, draftWithEditedMessage(state.drafts[sessionID] ?? "", message.text))
    window.dispatchEvent(new Event("ycoding:composer-expand"))
    setNote("Text copied to composer. The original is still queued.")
    clear = setTimeout(() => setNote(undefined), 6_000)
  }
  return <Show when={items().length > 0 || editing() || note() !== undefined}>
    <section ref={tray} class="pending-tray" aria-label="Pending messages" data-expanded={expanded() ? "true" : undefined}>
      <Show when={editing()}>{target => <div class="pending-tray__edit" role="group" aria-label="Edit pending message">
        <textarea ref={field} class="pending-tray__editor" aria-label="Queued message text" rows={3} value={text()} readOnly={busy() !== undefined}
          onInput={event => { setText(event.currentTarget.value); setSubmitted(false) }} onKeyDown={event => {
            if (event.isComposing) return
            if (event.key === "Escape") { event.stopPropagation(); event.preventDefault(); finish() }
            if (event.key === "Enter" && (event.ctrlKey || event.metaKey)) { event.stopPropagation(); event.preventDefault(); void save() }
          }} />
        <button type="button" class="pending-tray__action" aria-label="Save queued message" disabled={busy() !== undefined || submitted() || stale() || !text().trim() || target().original === text()} onClick={() => void save()}><Icon name="check" size={16} /></button>
        <button type="button" class="pending-tray__action" aria-label="Cancel queued edit" disabled={busy() !== undefined} onClick={finish}><Icon name="close" size={16} /></button>
      </div>}</Show>
      <Show when={items().length > 0 && !editing()}>
        <button type="button" class="pending-tray__toggle" aria-expanded={expanded()} aria-controls="pending-tray-list" onClick={() => setExpanded(!expanded())}>
          <Icon name="queue" size={16} /><strong>{items().length} pending</strong>
          <Show when={!expanded()}><PendingPreview class="pending-tray__preview" text={items()[0]!.text} /></Show>
          <Icon name={expanded() ? "chevron-down" : "chevron-up"} size={16} />
        </button>
        <Show when={expanded()}>
          <ol id="pending-tray-list" class="pending-tray__list">
            <For each={items().map((item) => item.id)}>{(id) => {
              const item = () => items().find((entry) => entry.id === id)
              return <Show when={item()}>{(entry) => <li class="pending-tray__item">
                <PendingPreview class="pending-tray__text" text={entry().text} />
                <button type="button" class="pending-tray__action" aria-label="Steer now" data-tooltip="Steer now" disabled={busy() !== undefined} onClick={() => void act("steer", id)}><Icon name="steer" size={16} /></button>
                <Show when={editable(id)}><button type="button" class="pending-tray__action" aria-label="Edit queued message" data-tooltip="Edit queued message" disabled={busy() !== undefined} onClick={() => begin(id)}><Icon name="edit" size={16} /></button></Show>
                <button type="button" class="pending-tray__action" aria-label="Copy to composer" data-tooltip="Copy text to composer · original stays queued" disabled={busy() !== undefined} onClick={() => copy(id)}><Icon name="copy" size={16} /></button>
                <button type="button" class="pending-tray__action pending-tray__delete" aria-label="Delete" data-tooltip="Delete" disabled={busy() !== undefined} onClick={() => void act("remove", id)}><Icon name="trash" size={16} /></button>
              </li>}</Show>
            }}</For>
          </ol>
        </Show>
      </Show>
      <Show when={note() ?? (stale() && busy() === undefined ? "That message changed or left the queue. Copy your changes before closing." : undefined)}>{(text) => <p class="pending-tray__note" role="status">{text()}</p>}</Show>
    </section>
  </Show>
}
