import { createEffect, createMemo, createSignal, onCleanup, Show, type JSX } from "solid-js"
import { onScreenEvent } from "./intelligent/screen-events"
import { McpApp, type McpAppHostHandlers, type McpAppView } from "./mcp-app"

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
  return <section ref={root} class="mcp-app-result" aria-label="MCP App view">
    <p class="mcp-app-result__meta">MCP app · Completed tool result</p>
    <Show when={view()} fallback={<>
      <button type="button" class="button button--secondary button--small" disabled={state() === "loading"} onClick={() => void read()}>Show MCP App</button>
      <Show when={state() === "loading"}><p role="status">Reading App…</p></Show>
      <Show when={state() === "unavailable"}><p role="status">App unavailable. The tool output is still available.</p></Show>
    </>}>{(value) => <>
      <div class="mcp-app-result__tabs" role="tablist" aria-label="MCP App display mode">
        <button type="button" role="tab" aria-selected={mode() === "interactive"} class="button button--ghost button--small" onClick={() => setMode("interactive")}>Interactive</button>
        <button type="button" role="tab" aria-selected={mode() === "text"} class="button button--ghost button--small" onClick={() => setMode("text")}>Text</button>
      </div>
      <Show when={mode() === "interactive"} fallback={<pre class="output"><code>{props.text}</code></pre>}>
        <McpApp view={value()} handlers={props.handlers} fallback={<pre class="output"><code>{props.text}</code></pre>} />
      </Show>
      <button type="button" class="button button--secondary button--small" onClick={() => props.onOpen({ scope: props.scope, view: value(), text: props.text, handlers: props.handlers })}>Show App in companion</button>
    </>}</Show>
  </section>
}
