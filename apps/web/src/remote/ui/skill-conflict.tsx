import { createEffect, createMemo, createSignal, For, onCleanup, onMount, Show } from "solid-js"
import { useRemote } from "../context"
import type { SkillPair } from "../projection"
import type { SkillScope } from "../store"
import { parseScreenHash } from "./screen-index-model"
import "./skill-conflict.css"

export function SkillConflict() {
  const remote = useRemote()
  const [open, setOpen] = createSignal(false)
  const [pairs, setPairs] = createSignal<readonly SkillPair[]>()
  const [message, setMessage] = createSignal("")
  const [pending, setPending] = createSignal(false)
  const [refresh, retry] = createSignal(0)
  const scope = createMemo((): SkillScope | undefined => {
    const state = remote.state()
    if (!open() || state.connection.kind !== "connected" || !state.activeDeviceID || !state.activeSessionID || state.view?.id !== state.activeSessionID) return undefined
    return { sessionID: state.activeSessionID, deviceID: state.activeDeviceID, generation: state.generation }
  }, undefined, { equals: (a, b) => a?.sessionID === b?.sessionID && a?.deviceID === b?.deviceID && a?.generation === b?.generation })
  onMount(() => {
    const jump = (event: Event) => {
      if (event instanceof CustomEvent) setOpen(event.detail === 95)
    }
    setOpen(parseScreenHash(location.hash) === 95)
    window.addEventListener("ycoding-screen", jump)
    onCleanup(() => window.removeEventListener("ycoding-screen", jump))
  })
  createEffect(() => {
    scope()
    setMessage("")
    setPending(false)
  })
  createEffect(() => {
    const owner = scope()
    refresh()
    setPairs(undefined)
    if (!owner) return
    const read = new AbortController()
    onCleanup(() => read.abort())
    void remote.store.readSkillConflicts(owner, read.signal).then((value) => {
      if (!read.signal.aborted) setPairs(value)
    }, (error: unknown) => {
      if (!read.signal.aborted) setMessage(error instanceof Error ? error.message : "Could not read Session skills.")
    })
  })
  const choose = async (pair: SkillPair, index: 0 | 1) => {
    const owner = scope()
    if (!owner || pending() || !pairs()?.includes(pair)) return
    setPending(true)
    setMessage("Saving choice…")
    const result = await remote.store.resolveSkillConflict(owner, pair[index].id, pair[index === 0 ? 1 : 0].id)
    if (owner !== scope()) return
    setPending(false)
    setMessage(result.message)
    retry((value) => value + 1)
  }
  return <section class="skill-conflict">
    <button type="button" class="button button--secondary" aria-expanded={open()} onClick={() => setOpen(!open())}>Skill conflict</button>
    <Show when={open()}>
      <Show when={scope()} fallback={<p role="status">Open a connected Session to compare active skills.</p>}>
        <Show when={message()}><p role="status">{message()}</p></Show>
        <Show when={pairs()} fallback={<Show when={!message()}><p role="status">Reading Session skills…</p></Show>}>{(items) =>
          <For each={items()} fallback={<p>No active skills conflict in this Session.</p>}>{(pair) => <article>
            <h3>Choose which skill to keep</h3>
            <For each={[0, 1] as const}>{(index) => <div>
              <strong>{pair[index].name}</strong>
              <code>{pair[index].id}</code>
              <details><summary>Compare instructions</summary><pre>{pair[index].content}</pre></details>
              <button type="button" class="button" disabled={pending()} onClick={() => void choose(pair, index)}>Keep {pair[index].id}</button>
            </div>}</For>
          </article>}</For>
        }</Show>
        <button type="button" class="button button--secondary" disabled={pending()} onClick={() => { setMessage(""); retry((value) => value + 1) }}>Refresh skills</button>
      </Show>
    </Show>
  </section>
}
