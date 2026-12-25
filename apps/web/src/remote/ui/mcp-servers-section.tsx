import { For, Show, createEffect, createSignal, on } from "solid-js"
import { useRemote } from "../context"
import { emptyMcpDraft, mcpAddition, mcpRequest, mcpStatusWord, mcpTemplateLine, readMcpServers, readMcpTemplates, type McpServerDraft, type McpServerRow, type McpTemplate } from "../mcp-servers"
import { describeOutcome } from "../outcome"
import type { RemoteTransportRequest } from "../../../../shared/src/remote/transport"
import type { RemoteOperation } from "../../../../shared/src/remote"
import "./mcp-servers-section.css"

export function McpServersSection(props: {
  readonly target: RemoteTransportRequest | undefined
  readonly reload: number
  readonly onTemplates: (templates: readonly McpTemplate[] | undefined) => void
}) {
  const remote = useRemote()
  const [servers, setServers] = createSignal<readonly McpServerRow[]>()
  const [templates, setTemplates] = createSignal<readonly McpTemplate[] | "unread">()
  const [message, setMessage] = createSignal("")
  const [busy, setBusy] = createSignal(false)
  const [draft, setDraft] = createSignal<McpServerDraft>(emptyMcpDraft)
  const [off, setOff] = createSignal(false)
  const blocked = () => busy() || !ready() || off()
  const ready = () => props.target !== undefined && remote.scope() !== undefined && remote.state().transport.kind === "open"
  let revision = 0

  const publish = (next: readonly McpTemplate[] | "unread" | undefined) => {
    setTemplates(() => next)
    props.onTemplates(next === "unread" ? undefined : next)
  }
  const readTemplates = async () => {
    const scope = remote.scope()
    const target = props.target
    if (!scope || !target) return
    const current = revision
    const outcome = await remote.queries.request(scope, "mcp.resource.catalog", mcpRequest(target))
    if (current !== revision) return
    publish((outcome.status === "ok" ? readMcpTemplates(outcome.value) : undefined) ?? "unread")
  }

  const request = async (operation: RemoteOperation, label: string, input?: Readonly<Record<string, unknown>>) => {
    const scope = remote.scope()
    const target = props.target
    if (!scope || !target) return undefined
    const current = revision
    const outcome = await remote.queries.request(scope, operation, mcpRequest(target, input))
    if (current !== revision) return undefined
    if (outcome.status === "ok") return outcome
    setMessage(describeOutcome(outcome, label))
    return undefined
  }
  const read = async () => {
    const scope = remote.scope()
    if (!scope) return
    const switches = await remote.queries.request(scope, "integration.switches.get", {})
    const data: unknown = switches.status === "ok" && typeof switches.value === "object" && switches.value !== null ? Reflect.get(switches.value, "data") : undefined
    setOff(typeof data === "object" && data !== null && Reflect.get(data, "mcpServers") === false)
    const outcome = await request("mcp.list", "MCP servers")
    if (!outcome) return
    const rows = readMcpServers(outcome.value)
    if (!rows) return setMessage("The machine returned an unreadable server list.")
    setServers(rows)
    await readTemplates()
  }
  const run = async (operation: RemoteOperation, label: string, input: Readonly<Record<string, unknown>>) => {
    if (busy() || !ready()) return false
    setBusy(true)
    setMessage("")
    const outcome = await request(operation, label, input)
    await read()
    setBusy(false)
    return outcome !== undefined
  }
  createEffect(on(() => `${remote.scope()?.deviceID}\n${remote.scope()?.generation}\n${JSON.stringify(props.target)}\n${ready()}`, () => {
    revision += 1
    setServers(undefined)
    publish(undefined)
    setMessage("")
    setBusy(false)
    if (ready()) void read()
  }))
  createEffect(on(() => props.reload, () => { if (ready()) void read() }, { defer: true }))
  const edit = (patch: Partial<McpServerDraft>) => setDraft((value) => ({ ...value, ...patch }))
  const submit = async (event: Event) => {
    event.preventDefault()
    const addition = mcpAddition(draft())
    if (typeof addition === "string") return setMessage(addition)
    if (await run("mcp.add", "Add MCP server", addition)) setDraft(emptyMcpDraft)
  }
  return <section class="mcp-servers" aria-label="MCP servers">
    <h2>Servers</h2>
    <Show when={off()}><p class="mg-note" role="status">MCP servers are switched off on this machine, so Connect and Add are unavailable. <a href="#settings/plugins">Open the switch in Settings</a></p></Show>
    <Show when={message()}><p class="mg-note" role="alert">{message()}</p></Show>
    <Show when={servers()} fallback={<p class="mg-empty" role="status">{ready() ? message() ? "Server state was not received." : "Reading servers…" : "Connect to a machine and choose a workspace or Session."}</p>}>{(rows) =>
      <ul class="mcp-servers__list">
        <For each={rows()} fallback={<li class="mg-empty">No MCP servers on this machine.</li>}>{(row) =>
          <li class="mcp-servers__row">
            <span><strong>{row.name}</strong><small>{mcpStatusWord[row.status]}</small><small>{mcpTemplateLine(row, templates())}</small><Show when={row.error}><small>{row.error}</small></Show></span>
            <button type="button" class="button button--secondary button--small" disabled={busy() || !ready() || off() && row.status !== "connected"} aria-label={`${row.status === "connected" ? "Disconnect" : "Connect"} ${row.name}`}
              onClick={() => void run(row.status === "connected" ? "mcp.disconnect" : "mcp.connect", row.status === "connected" ? "Disconnect" : "Connect", { server: row.name })}>{row.status === "connected" ? "Disconnect" : "Connect"}</button>
          </li>
        }</For>
      </ul>
    }</Show>
    <form class="mcp-servers__form" aria-label="Add MCP server" onSubmit={(event) => void submit(event)}>
      <h3>Add a server</h3>
      <label>Name<input value={draft().name} onInput={(event) => edit({ name: event.currentTarget.value })} /></label>
      <label>HTTPS address<input inputmode="url" autocomplete="off" spellcheck={false} value={draft().url} onInput={(event) => edit({ url: event.currentTarget.value })} /></label>
      <label>Headers, one Name: value per line<textarea rows={2} autocomplete="off" spellcheck={false} value={draft().secrets} onInput={(event) => edit({ secrets: event.currentTarget.value })} /></label>
      <button type="submit" class="button button--primary button--small" disabled={blocked()}>Add server</button>
      <p class="mg-note">A server that runs a command must be added on the machine itself.</p>
      <p class="mg-note">Header values go to the machine once and are never shown again. An added server lasts until YCoding restarts.</p>
    </form>
  </section>
}
