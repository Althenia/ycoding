import { createEffect, createMemo, createSignal, onCleanup, Show, type JSX } from "solid-js"
import type { AssistantPart, SessionView } from "../projection"
import { mediaLabels } from "../presentation/media-results"
import type { RemoteStoreState } from "../store"
import { onScreenEvent } from "./intelligent/screen-events"
import { McpApp, type McpAppHostHandlers, type McpAppView } from "./mcp-app"

export type AppSource = {
  readonly deviceID: string
  readonly generation: number
  readonly sessionID: string
  readonly sourceEpoch?: string
  readonly messageID: string
  readonly callID: string
  readonly name: string
  readonly completed?: number
}

export function appCandidate(part: AssistantPart): part is Extract<AssistantPart, { kind: "tool" }> {
  return part.kind === "tool" && part.status === "completed" && !!part.callID.trim() && !!part.name.trim() && !mediaLabels(part).length
}

export function currentAppSource(source: AppSource, state: Pick<RemoteStoreState, "activeDeviceID" | "activeSessionID" | "generation"> & {
  readonly view?: Pick<SessionView, "id" | "messages" | "sourceEpoch">
}): boolean {
  if (source.deviceID !== state.activeDeviceID || source.generation !== state.generation || source.sessionID !== state.activeSessionID ||
    source.sessionID !== state.view?.id || source.sourceEpoch !== state.view.sourceEpoch) return false
  const message = state.view.messages.find(item => item.id === source.messageID)
  return message?.kind === "assistant" && !message.shortened && message.parts.some(part => appCandidate(part) &&
    part.callID === source.callID && part.name === source.name && part.completed === source.completed)
}

export interface OpenMcpApp {
  readonly scope: string
  readonly view: McpAppView
  readonly text: string
  readonly handlers?: McpAppHostHandlers
}

export function McpAppResult(props: {
  readonly scope: string
  readonly load: () => Promise<McpAppView | undefined>
  readonly handlers?: McpAppHostHandlers
  readonly text: string
  readonly onOpen: (app: OpenMcpApp) => void
}): JSX.Element {
  const [state, setState] = createSignal<"idle" | "loading" | "unavailable" | McpAppView>("idle")
  const [mode, setMode] = createSignal<"interactive" | "text">("interactive")
  const scope = createMemo(() => props.scope)
  let root: HTMLElement | undefined
  let alive = true
  let request = 0
  createEffect(() => { void scope(); ++request; setState("idle"); setMode("interactive") })
  onCleanup(() => { alive = false; ++request })
  onCleanup(onScreenEvent(screen => {
    if (screen === 100) root?.scrollIntoView({ block: "nearest" })
  }))
  const read = async () => {
    if (state() === "loading") return
    const owned = ++request
    const startedScope = scope()
    setState("loading")
    const data = await props.load().catch(() => undefined)
    if (alive && owned === request && startedScope === scope()) setState(data ?? "unavailable")
  }
  const view = () => {
    const value = state()
    return typeof value === "string" ? undefined : value
  }
  const switchTab = (event: KeyboardEvent) => {
    const tabs = root?.querySelectorAll<HTMLButtonElement>('[role="tab"]')
    if (!tabs?.length) return
    const next = event.key === "Home" ? 0 : event.key === "End" ? 1 : event.key === "ArrowLeft" || event.key === "ArrowRight" ? Number(mode() === "interactive") : undefined
    if (next === undefined) return
    event.preventDefault()
    setMode(next === 0 ? "interactive" : "text")
    tabs[next]?.focus()
  }
  return <section ref={root} class="mcp-app-result" aria-label="MCP App view">
    <p class="mcp-app-result__meta">MCP app · Completed tool result</p>
    <Show when={view()} fallback={<>
      <button type="button" class="button button--secondary button--small" disabled={state() === "loading"} onClick={() => void read()}>Show MCP App</button>
      <Show when={state() === "loading"}><p role="status">Reading App…</p></Show>
      <Show when={state() === "unavailable"}><p role="status">App unavailable. The tool output is still available.</p></Show>
    </>}>{(value) => <>
      <div class="mcp-app-result__tabs" role="tablist" aria-label="MCP App display mode">
        <button type="button" role="tab" onKeyDown={switchTab} tabindex={mode() === "interactive" ? 0 : -1} aria-selected={mode() === "interactive"} class="button button--ghost button--small" onClick={() => setMode("interactive")}>Interactive</button>
        <button type="button" role="tab" onKeyDown={switchTab} tabindex={mode() === "text" ? 0 : -1} aria-selected={mode() === "text"} class="button button--ghost button--small" onClick={() => setMode("text")}>Text</button>
      </div>
      <Show when={mode() === "interactive"} fallback={<pre class="output"><code>{props.text}</code></pre>}>
        <McpApp view={value()} handlers={props.handlers} fallback={<pre class="output"><code>{props.text}</code></pre>} />
      </Show>
      <button type="button" class="button button--secondary button--small" onClick={() => props.onOpen({ scope: props.scope, view: value(), text: props.text, handlers: props.handlers })}>Show App in companion</button>
    </>}</Show>
  </section>
}
