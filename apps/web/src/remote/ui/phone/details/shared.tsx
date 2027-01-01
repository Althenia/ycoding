import { createMemo, createSignal, For, onCleanup, onMount, Show, type JSX, type Signal } from "solid-js"
import { useRemote } from "../../../context"
import type { RemoteStore } from "../../../store"
import { copyText } from "../../clipboard"
import type { PhoneProps } from "../contract"
import { PhoneButton, PhoneIcon, PhoneNotice, PhoneRow } from "../controls"

export function useDetail(props: PhoneProps) {
  const remote = useRemote()
  const state = remote.state
  const online = createMemo(() => state().connection.kind === "connected" && state().transport.kind === "open")
  const session = createMemo(() => {
    const item = state().selectedSessionInfo
    if (!item || item.archived || item.removed || state().deletedSessionIDs?.includes(item.id) || state().hiddenSessionIDs?.includes(item.id) || item.id !== state().activeSessionID || props.target.sessionID && item.id !== props.target.sessionID) return undefined
    return item
  })
  const view = createMemo(() => {
    const current = state().view
    return current && current.id === session()?.id && !current.archived && !current.removed ? current : undefined
  })
  const current = createMemo(() => {
    const live = state().live
    return online() && !!view() && !!live?.verified && live.sessionID === view()?.id && live.status === "live"
  })
  const scope = createMemo(() => JSON.stringify([state().owner?.id, state().activeDeviceID, state().generation, state().activeSessionID, props.workspaceID]))
  let alive = true
  onCleanup(() => { alive = false })
  const ticket = () => {
    const opened = scope()
    const fence = remote.store.selectionFence()
    return () => alive && scope() === opened && fence === remote.store.selectionFence()
  }
  const copy = async (text: string) => {
    const owns = ticket()
    const copied = await copyText(text).catch(() => false)
    if (owns()) props.notify(copied ? "Copied." : "Copy failed. Select the text and copy it manually.", !copied)
  }
  return { remote, state, online, session, view, current, scope, ticket, copy }
}

type ActionState = { pending: boolean; message: string }
const heldActions = new WeakMap<RemoteStore, Signal<ReadonlyMap<string, ActionState>>>()

export function useActionHold(store: RemoteStore, subject: () => string) {
  const ledger = heldActions.get(store) ?? createSignal<ReadonlyMap<string, ActionState>>(new Map())
  heldActions.set(store, ledger)
  const [entries, update] = ledger
  const held = () => entries().get(subject())
  const full = () => entries().size >= 128
  const begin = () => {
    const key = subject()
    if (entries().has(key) || full()) return undefined
    update(previous => new Map(previous).set(key, { pending: true, message: "Waiting for the machine…" }))
    return (uncertain?: string) => update(previous => {
      const next = new Map(previous)
      if (uncertain) next.set(key, { pending: false, message: uncertain })
      else next.delete(key)
      return next
    })
  }
  const message = () => held()?.message ?? (full() ? "Too many results are still unknown. Check the work on the connected machine." : undefined)
  return { begin, message, pending: () => !!held()?.pending }
}

export function dateLabel(value?: number) {
  if (value === undefined || !Number.isFinite(value)) return "Time not reported"
  return new Date(value).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" })
}

export function saveFile(data: Blob, name: string) {
  const url = URL.createObjectURL(data)
  const anchor = document.createElement("a")
  anchor.href = url
  anchor.download = name.replace(/[\\/\u0000-\u001f\u007f]/gu, "-")
  anchor.click()
  queueMicrotask(() => URL.revokeObjectURL(url))
}

export function NeedChat(props: { phone: PhoneProps; reason?: string }) {
  return <>
    <PhoneNotice>{props.reason ?? "Open a chat to see its work on this machine."}</PhoneNotice>
    <PhoneRow title="Choose a chat" icon="chat" onClick={() => props.phone.tab("sessions")} />
  </>
}

export function SwitchRow(props: { title: string; value: boolean; disabled?: boolean; describedBy?: string; onChange: (value: boolean) => void }) {
  return <button type="button" role="switch" class="pd-switch" aria-label={props.title} aria-describedby={props.describedBy} aria-checked={props.value} disabled={props.disabled} onClick={() => props.onChange(!props.value)}>
    <span>{props.title}</span><span class="pd-switch__track" aria-hidden="true"><span /></span>
  </button>
}

export function Pick<T extends string>(props: { title: string; label?: string; value: T; options: readonly { id: T; label: string; disabled?: boolean }[]; disabled?: boolean; onChange: (value: T) => void }) {
  return <label class="pd-pick"><span>{props.title}</span>
    <select aria-label={props.label ?? props.title} value={props.value} disabled={props.disabled} onChange={event => {
      const node = event.currentTarget
      const option = props.options.find(item => item.id === node.value && !item.disabled)
      if (option) props.onChange(option.id)
      node.value = props.value
    }}>
      <For each={props.options}>{item => <option value={item.id} selected={item.id === props.value} disabled={item.disabled}>{item.label}</option>}</For>
    </select>
  </label>
}

export function Search(props: { label: string; value: string; onChange: (value: string) => void; limit?: number }) {
  return <label class="pd-search"><PhoneIcon name="search" size={20}/><input type="search" autocapitalize="off" autocomplete="off" maxlength={props.limit ?? 200} aria-label={props.label} placeholder={props.label} value={props.value} onInput={event => props.onChange(event.currentTarget.value)} /></label>
}

export function Confirm(props: { title: string; children: JSX.Element; cancel?: string; submit: string; tone?: "accent" | "danger"; disabled?: boolean; busy?: boolean; onCancel: () => void; onConfirm: () => void }) {
  let box: HTMLDivElement | undefined
  onMount(() => {
    const opener = document.activeElement
    const cancel = box?.querySelector<HTMLButtonElement>(":scope > button[data-cancel]")
    if (!cancel || cancel.disabled || cancel.closest("[inert]")) return
    const frame = requestAnimationFrame(() => {
      if (!cancel.isConnected || cancel.disabled || cancel.closest("[inert]") || document.querySelector("dialog[open]") && !cancel.closest("dialog[open]")) return
      const active = document.activeElement
      if (active && active !== opener && active !== document.body && !active.matches(".phone__scroll, .overlay__close")) return
      cancel.focus({ preventScroll: true })
      const reader = box?.closest(".phone__scroll, .overlay__body")
      const target = reader && box && box.offsetHeight <= reader.clientHeight ? box : cancel
      target.scrollIntoView({ block: "nearest", behavior: "instant" })
    })
    onCleanup(() => {
      cancelAnimationFrame(frame)
      if (!box?.contains(document.activeElement) || !(opener instanceof HTMLElement)) return
      queueMicrotask(() => {
        if (opener.isConnected && document.activeElement === document.body && !opener.closest("[inert]")) opener.focus({ preventScroll: true })
      })
    })
  })
  return <div class="pd-confirm" role="group" aria-label={props.title} ref={box}>
    <strong>{props.title}</strong><div class="pd-prose">{props.children}</div>
    <PhoneButton tone="secondary" autofocus disabled={props.busy} onClick={props.onCancel}>{props.cancel ?? "Cancel"}</PhoneButton>
    <PhoneButton tone={props.tone ?? "danger"} disabled={props.disabled || props.busy} busy={props.busy} onClick={props.onConfirm}>{props.submit}</PhoneButton>
  </div>
}

export function Code(props: { title: string; text: string; wrap?: boolean; children?: JSX.Element }) {
  return <section class="pd-code" aria-label={props.title}>
    <strong>{props.title}</strong>
    <pre classList={{ "pd-code--wrap": props.wrap !== false }} tabindex="0">{props.text}</pre>
    {props.children}
  </section>
}

export function SignalPlot(props: { label: string; values: readonly (number | undefined)[]; format?: (value: number, index: number) => string; empty?: string; wave?: boolean; maximum?: number }) {
  const [selected, setIndex] = createSignal<number>()
  const values = createMemo(() => props.values.slice(-48).map(value => value !== undefined && Number.isFinite(value) && value >= 0 ? value : undefined))
  const last = () => values().length - 1
  const index = () => Math.min(selected() ?? last(), last())
  const peak = createMemo(() => props.maximum ?? Math.max(0, ...values().filter(value => value !== undefined)))
  const present = () => values().some(value => value !== undefined)
  const caption = (i: number) => {
    const value = values()[i]
    return value === undefined ? "No reading for this point" : props.format?.(value, i + props.values.length - values().length) ?? String(value)
  }
  return <Show when={present()} fallback={<div class="pd-gap">{props.empty ?? "No measurements yet"}</div>}>
    <div class="pd-plot" classList={{ "pd-plot--wave": props.wave }} role={props.format ? "slider" : "img"} aria-label={props.label}
      tabindex={props.format ? 0 : undefined} aria-valuemin={props.format ? 1 : undefined} aria-valuemax={props.format ? values().length : undefined}
      aria-valuenow={props.format ? index() + 1 : undefined}
      aria-valuetext={props.format ? caption(index()) : undefined}
      onKeyDown={event => {
        if (!props.format || !["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown", "Home", "End"].includes(event.key)) return
        event.preventDefault()
        const step = event.key === "ArrowLeft" || event.key === "ArrowDown" ? -1 : 1
        setIndex(event.key === "Home" ? 0 : event.key === "End" ? last() : Math.max(0, Math.min(last(), index() + step)))
      }} onClick={event => {
        if (!props.format || document.getSelection()?.isCollapsed === false) return
        const box = event.currentTarget.getBoundingClientRect()
        if (box.width) setIndex(Math.max(0, Math.min(last(), Math.floor((event.clientX - box.x) * values().length / box.width))))
      }}>
      <For each={values()}>{(value, i) => <i aria-hidden="true" classList={{ "pd-plot__current": selected() !== undefined && index() === i() }} style={{height: value === undefined ? "0" : `clamp(2px, ${100 * value / (peak() || 1)}%, 100%)`}}/>}</For>
      <Show when={props.format && selected() !== undefined}><output>{caption(index())}</output></Show>
    </div>
  </Show>
}

export function SoundCard(props: { title: string; status: string; values?: readonly number[]; children: JSX.Element; gap?: string }) {
  return <section class="pd-sound" aria-label={props.title}>
    <h2>{props.title}</h2>
    <SignalPlot wave maximum={1} values={props.values ?? []} label="Measured audio level" empty={props.gap ?? "No audio samples"} />
    <p role="status">{props.status}</p>
    <div class="pd-actions">{props.children}</div>
  </section>
}

export function DraftField(props: { label: string; text: string; update: (text: string) => void; placeholder?: string; limit: number; disabled?: boolean }) {
  return <label class="phone__field"><span>{props.label}</span><textarea aria-label={props.label} maxlength={props.limit} value={props.text} placeholder={props.placeholder} disabled={props.disabled} onInput={event => props.update(event.currentTarget.value)}/></label>
}
