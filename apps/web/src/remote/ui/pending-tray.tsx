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
  let tray: HTMLElement | undefined
  let clear: ReturnType<typeof setTimeout> | undefined
  onCleanup(() => clearTimeout(clear))
  const activeSessionID = remote.select((state) => state.activeSessionID)
  createEffect(on(activeSessionID, () => { setExpanded(false); setNote(undefined); setBusy(undefined) }, { defer: true }))
  onMount(() => {
    const stop = onSessionToolScreen(75, (event) => {
      if (!claimSessionToolJump(event)) return
      clearTimeout(clear)
      if (items().length === 0) {
        setNote(sessionToolPrerequisite(75))
        clear = setTimeout(() => setNote(undefined), 6_000)
        return
      }
      setNote(undefined)
      setExpanded(true)
      queueMicrotask(() => {
        tray?.querySelector<HTMLButtonElement>("#pending-tray-list button, .pending-tray__toggle")?.focus({ preventScroll: true })
      })
    })
    onCleanup(stop)
  })
  const act = async (kind: "remove" | "steer", id: string) => {
    if (busy() !== undefined) return
    setBusy(id)
    setNote(undefined)
    clearTimeout(clear)
    const result = await remote.store.settlePendingInput(kind, id)
    setBusy(undefined)
    setNote(result)
    if (result !== undefined) clear = setTimeout(() => setNote(undefined), 6_000)
  }
  const edit = async (id: string) => {
    if (busy() !== undefined) return
    const sessionID = remote.state().activeSessionID
    const message = remote.state().view?.messages.find((entry) => entry.id === id)
    setBusy(id)
    setNote(undefined)
    clearTimeout(clear)
    const result = await remote.store.settlePendingInput("remove", id)
    setBusy(undefined)
    if (result === undefined && message?.kind === "user" && sessionID !== undefined) {
      remote.store.setDraft(sessionID, draftWithEditedMessage(remote.state().drafts[sessionID] ?? "", message.text))
      window.dispatchEvent(new Event("ycoding:composer-expand"))
      return
    }
    setNote(result)
    if (result !== undefined) clear = setTimeout(() => setNote(undefined), 6_000)
  }
  return <Show when={items().length > 0 || note() !== undefined}>
    <section ref={tray} class="pending-tray" aria-label="Pending messages" data-expanded={expanded() ? "true" : undefined}>
      <Show when={items().length > 0}>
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
                <button type="button" class="pending-tray__action" aria-label="Edit" data-tooltip="Edit" disabled={busy() !== undefined} onClick={() => void edit(id)}><Icon name="edit" size={16} /></button>
                <button type="button" class="pending-tray__action pending-tray__delete" aria-label="Delete" data-tooltip="Delete" disabled={busy() !== undefined} onClick={() => void act("remove", id)}><Icon name="trash" size={16} /></button>
              </li>}</Show>
            }}</For>
          </ol>
        </Show>
      </Show>
      <Show when={note()}>{(text) => <p class="pending-tray__note" role="status">{text()}</p>}</Show>
    </section>
  </Show>
}
