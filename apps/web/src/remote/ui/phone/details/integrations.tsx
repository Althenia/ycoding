import { createEffect, createMemo, createSignal, For, Match, on, onCleanup, Show, Switch } from "solid-js"
import type { RemoteDotsComputerTarget } from "@ycoding-ai/remote"
import { appUpdate } from "../../../../pwa/update"
import { dotsClient } from "../../../dots"
import { emptyMcpDraft, mcpAddition, mcpRequest, mcpStatusWord, mcpTemplateLine, readMcpServers, readMcpTemplates, type McpServerDraft, type McpServerRow, type McpTemplate } from "../../../mcp-servers"
import { describeOutcome } from "../../../outcome"
import { remoteKeys } from "../../../queries"
import { createRemoteQuery } from "../../../query"
import { attachTargetValid, detachTargetValid, dotsConnectionView } from "../../../view-model"
import { dotsSessions, filterMcpItems, mcpKindWord } from "../../management-pages-model"
import { useIntegrationSwitches } from "../../settings-v3-pages"
import type { PhoneProps } from "../contract"
import { PhoneButton, PhoneNotice, PhoneRow, PhoneSection } from "../controls"
import { CatalogStatus, useCatalog } from "./catalog"
import { PageList } from "./paging"
import { Confirm, dateLabel, Search, SwitchRow, useDetail } from "./shared"

function Switches(props: PhoneProps) {
  const controls = useIntegrationSwitches()
  const detail = useDetail(props)
  const name = (key: "plugins" | "mcpServers") => key === "plugins" ? "Plugins" : "MCP servers"
  const submit = async (key: "plugins" | "mcpServers", enabled: boolean) => {
    const current = controls.status()
    if (!current || current[key] === enabled || controls.saving() || !detail.online()) return
    const owns = detail.ticket()
    const ok = await controls.save({ [key]: enabled })
    if (owns() && ok && controls.status()?.[key] === enabled) props.notify(`${name(key)} ${enabled ? "enabled" : "disabled"}.`)
  }
  return <div aria-busy={controls.reading() || controls.saving()}>
    <p class="pd-prose">Changes apply to configured tools in all Sessions on this machine.</p>
    <For each={["plugins", "mcpServers"] as const}>{key =>
      <Show when={controls.status()} fallback={<PhoneRow title={name(key)} value={controls.reading() ? "Checking…" : "Check machine"}/>}>{status => <SwitchRow title={name(key)} value={status()[key]} disabled={controls.saving() || !detail.online()} onChange={enabled => void submit(key, enabled)}/>}</Show>
    }</For>
    <Show when={controls.failure()}>{error => <PhoneNotice error>{error()}</PhoneNotice>}</Show>
    <PhoneRow title="Installed plugins" icon="package" onClick={() => props.go("plugins")}/>
    <PhoneRow title="Manage MCP servers" icon="server" onClick={() => props.go("mcp")}/>
    <PhoneRow title="Chrome" icon="globe" value="Connect" onClick={() => props.go("chrome")}/>
    <PhoneRow title="Dots" icon="sparkles" value="Access" onClick={() => props.go("dots")}/>
    <PhoneRow title="Google Meet" icon="globe" value="Review link" onClick={() => props.go("link")}/>
    <PhoneRow title="Connect integration" icon="plus" onClick={() => props.go("connect")}/>
  </div>
}

type Change = { owner: string; item: McpServerRow } | { owner: string; draft: McpServerDraft }

function Mcp(props: PhoneProps) {
  const data = useCatalog(props)
  const detail = data.detail
  const controls = useIntegrationSwitches()
  const [servers, setServers] = createSignal<readonly McpServerRow[]>()
  const [templates, setTemplates] = createSignal<readonly McpTemplate[] | "unread">()
  const [error, setError] = createSignal<string>()
  const [busy, saving] = createSignal(false)
  const [loading, reading] = createSignal(false)
  const [query, search] = createSignal("")
  const [open, show] = createSignal(props.target.itemID === "add")
  const [draft, setDraft] = createSignal(emptyMcpDraft)
  const [result, tell] = createSignal<string>()
  const [failed, setFailed] = createSignal(false)
  const [resource, inspect] = createSignal<string>()
  const configured = createMemo(() => data.detail.online() && !!data.target() && !!detail.remote.scope())
  const allowed = () => configured() && controls.status()?.mcpServers === true && !!servers() && !busy() && !loading()
  const addition = createMemo(() => mcpAddition(draft()))
  const issue = createMemo(() => {
    const value = addition()
    return typeof value === "string" ? value : undefined
  })
  const items = createMemo(() => filterMcpItems(data.catalog(), templateRows(), query()))
  function templateRows() {
    const rows = templates()
    return rows === "unread" ? undefined : rows
  }
  let controller: AbortController | undefined
  const read = async () => {
    controller?.abort()
    const scope = detail.remote.scope()
    const target = data.target()
    if (!scope || !target || !configured()) return
    const readingScope = data.owner()
    const request = new AbortController()
    const input = { ...mcpRequest(target), signal: request.signal }
    controller = request
    reading(true)
    setError(undefined)
    const [list, catalog] = await Promise.all([detail.remote.queries.request(scope, "mcp.list", input), detail.remote.queries.request(scope, "mcp.resource.catalog", input)])
    if (readingScope !== data.owner() || request.signal.aborted) return
    reading(false)
    const next = list.status === "ok" ? readMcpServers(list.value) : undefined
    const resources = catalog.status === "ok" ? readMcpTemplates(catalog.value) : undefined
    setServers(next)
    setTemplates(resources ?? "unread")
    if (!next) setError(list.status === "ok" ? "The machine returned an unreadable server list." : describeOutcome(list, "Read MCP servers"))
    else if (!resources) setError(catalog.status === "ok" ? "The machine returned unreadable templates." : describeOutcome(catalog, "Read resource templates"))
  }
  createEffect(on([data.owner, configured], () => {
    setServers(undefined)
    setTemplates(undefined)
    setDraft(emptyMcpDraft)
    setError(undefined)
    tell(undefined)
    inspect(undefined)
    reading(false)
    saving(false)
    if (configured()) void read()
    onCleanup(() => controller?.abort())
  }))
  onCleanup(appUpdate.holdWhile(() => busy() || !!draft().name || !!draft().url || !!draft().secrets))
  const changeable = (row: McpServerRow) => !!servers()?.includes(row) && !busy() && !loading() && configured() && row.status !== "pending" && (row.status === "connected" || allowed())
  const eligible = (choice: Change) => {
    if (choice.owner !== data.owner()) return false
    if ("item" in choice) return changeable(choice.item)
    const value = addition()
    return choice.draft === draft() && typeof value !== "string" && allowed() && !servers()?.some(row => row.name === value.server)
  }
  const apply = async (choice: Change) => {
    const scope = detail.remote.scope()
    const target = data.target()
    if (!scope || !target || !eligible(choice)) return
    const input = "item" in choice ? { server: choice.item.name } : mcpAddition(choice.draft)
    if (typeof input === "string") return
    const operation = "draft" in choice ? "mcp.add" : choice.item.status === "connected" ? "mcp.disconnect" : "mcp.connect"
    const owns = detail.ticket()
    saving(true)
    tell(undefined)
    if ("draft" in choice) setDraft({ ...choice.draft, secrets: "" })
    const response = await detail.remote.queries.request(scope, operation, mcpRequest(target, input))
    if (!owns() || choice.owner !== data.owner()) return
    setFailed(response.status !== "ok")
    if (response.status === "ok") {
      if ("draft" in choice) { setDraft(emptyMcpDraft); show(false) }
      tell(`Request accepted for ${input.server}. Check the reported state below.`)
    } else tell(response.status === "unknown" ? "Result not confirmed. Check the server list before trying again." : describeOutcome(response, "MCP server change"))
    await read()
    if (!owns()) return
    data.reload()
    saving(false)
  }
  const request = (item?: McpServerRow) => {
    const owner = data.owner()
    if (!owner) return
    void apply(item ? { owner, item } : { owner, draft: draft() })
  }
  const edit = (patch: Partial<McpServerDraft>) => setDraft(value => ({ ...value, ...patch }))
  return <div aria-busy={loading() || controls.reading()}>
    <p class="pd-prose">Tool discovery and permissions</p>
    <Show when={!controls.status()?.mcpServers}><PhoneRow title="Integration settings" detail={controls.status() ? "MCP servers are switched off." : controls.reading() ? "Checking MCP access…" : "MCP access not reported."} icon="settings" onClick={() => props.go("setintegrations")}/></Show>
    <Show when={error()}>{text => <PhoneNotice error>{text()}</PhoneNotice>}</Show>
    <Show when={loading()}><PhoneNotice>Reading servers and templates…</PhoneNotice></Show>
    <Show when={result()}>{text => <PhoneNotice error={failed()}>{text()}</PhoneNotice>}</Show>
    <PageList items={servers() ?? []} fallback={servers() && <PhoneNotice>No MCP servers on this machine.</PhoneNotice>}>{row => <>
      <PhoneRow title={row.name} value={mcpStatusWord[row.status]} detail={mcpTemplateLine(row, templates())} icon="server" onClick={() => inspect(previous => previous === row.name ? undefined : row.name)}/>
      <Show when={resource() === row.name}>
        <Show when={row.error}><PhoneNotice error>{row.error}</PhoneNotice></Show>
        <p class="pd-detail">This changes the server connection for the chosen workspace.</p>
        <PhoneButton tone="secondary" disabled={!changeable(row)} onClick={() => request(row)}>{row.status === "connected" ? "Disconnect" : "Connect"} {row.name}</PhoneButton>
      </Show>
    </>}</PageList>
    <PhoneRow title="Add server" value={open() ? "Close" : "Configure"} icon="plus" onClick={() => { show(value => !value); if (!open()) setDraft(emptyMcpDraft) }}/>
    <Show when={open()}>
      <label class="phone__field">Name<input autocomplete="off" disabled={busy()} value={draft().name} onInput={event => edit({ name: event.currentTarget.value })}/></label>
      <label class="phone__field">HTTPS address<input type="url" inputmode="url" autocapitalize="off" autocomplete="off" spellcheck={false} disabled={busy()} value={draft().url} onInput={event => edit({ url: event.currentTarget.value })}/></label>
      <label class="phone__field">Headers, one Name: value per line<textarea autocapitalize="off" autocomplete="off" spellcheck={false} disabled={busy()} value={draft().secrets} onInput={event => edit({ secrets: event.currentTarget.value })}/></label>
      <p class="pd-detail">Headers go to the machine once. Add command-based servers on the machine itself.</p>
      <Show when={(draft().url || draft().name) && issue()}>{message => <PhoneNotice>{message()}</PhoneNotice>}</Show>
      <Show when={servers()?.some(row => row.name === draft().name.trim())}><PhoneNotice error>A server with this name already exists.</PhoneNotice></Show>
      <Show when={typeof addition() !== "string"}><p class="pd-detail">{new URL(draft().url).origin} · Available until YCoding restarts.</p></Show>
      <PhoneButton disabled={!allowed() || typeof addition() === "string" || servers()?.some(row => row.name === draft().name.trim())} onClick={() => request()}>Add to workspace</PhoneButton>
    </Show>
    <PhoneRow title="Refresh servers" icon="refresh" disabled={!configured() || busy() || loading()} onClick={() => void read()}/>
    <PhoneSection title="Resources and templates"/>
    <Search label="Search resources" value={query()} onChange={search}/>
    <PageList items={items()} fallback={data.catalog() && <PhoneNotice>No matching resources.</PhoneNotice>}>{item => <article class="pd-fact">
      <strong>{item.name} · {mcpKindWord[item.kind]}</strong>{item.uri}<p>{item.description}</p>
      <Show when={item.server}><p>Server · {item.server}</p></Show>
    </article>}</PageList>
    <CatalogStatus data={data}/>
  </div>
}

type ComputerReview = {
  readonly action: "attach" | "detach"
  readonly target: RemoteDotsComputerTarget
  readonly scope: string
  readonly revision: number
  readonly name: string
}

function Dots(props: PhoneProps) {
  const detail = useDetail(props)
  const remote = detail.remote
  const device = () => detail.state().devices.find(item => item.id === detail.state().activeDeviceID)
  const query = createRemoteQuery(remote.store.queryClient, () => {
    const scope = remote.scope()
    return { queryKey: scope ? remoteKeys.dots(scope) : ["remote", "dots", "idle"] as const, enabled: detail.online() && !!scope, retry: false, staleTime: 0,
      queryFn: ({ signal }: { signal: AbortSignal }) => dotsClient(remote.store.link, scope!).get(signal) }
  })
  const [changing, change] = createSignal(false)
  const [error, setError] = createSignal<string>()
  const status = () => query().data
  const linked = createMemo(() => dotsSessions(detail.state().sessions.filter(row => !row.removed && !row.archived && !detail.state().hiddenSessionIDs?.includes(row.id))))
  const view = createMemo(() => dotsConnectionView({ status: status(), computer: device()?.name, online: detail.online(), loading: query().isLoading, refreshing: query().isFetching, pending: changing(), error: query().error?.message }))
  const [review, setReview] = createSignal<ComputerReview>()
  const computerName = () => [view().computer, view().name, view().executor?.name].filter(Boolean).join(" · ")
  const bound = (request: ComputerReview) => {
    const input = { status: status(), online: detail.online(), error: query().error?.message, target: request.target }
    return request.scope === detail.scope() && request.revision === status()?.access.revision && request.name === computerName() &&
      (request.action === "attach" ? attachTargetValid(input) : detachTargetValid(input))
  }
  const prepare = (action: ComputerReview["action"]) => {
    const current = status()
    const target = current?.computer?.target
    if (!target || changing() || query().isError || query().isFetching) return
    const request = { action, target, scope: detail.scope(), revision: current.access.revision, name: computerName() }
    if (!bound(request)) return
    setError(undefined)
    setReview(request)
  }
  createEffect(() => {
    const request = review()
    if (!request || bound(request)) return
    setReview(undefined)
    setError("The computer or its access changed. Check the current connection and review it again.")
  })
  const submit = async (request: "access" | ComputerReview) => {
    const scope = remote.scope()
    const value = status()
    if (!scope || !value || changing() || query().isFetching || query().isError || !detail.online()) return
    if (request === "access" ? !view().canChange : request !== review() || !bound(request)) return
    const owns = detail.ticket()
    const client = dotsClient(remote.store.link, scope)
    setReview(undefined)
    change(true)
    setError(undefined)
    const result = await (request === "access" ? client.set(!value.access.enabled, value.access.revision) : client[request.action](request.target)).catch(() => undefined)
    if (!owns()) return
    if (result?.status === "ok") remote.store.queryClient.setQueryData(remoteKeys.dots(scope), result.value)
    if (result?.status !== "ok") {
      setError(result ? describeOutcome(result, "Dots change") : "The outcome is unknown. Check the current connection before trying again.")
      await query().refetch()
    }
    if (owns()) change(false)
  }
  createEffect(on(detail.scope, () => { change(false); setError(undefined); setReview(undefined) }, { defer: true }))
  return <div aria-busy={query().isFetching || changing()}>
    <p class="pd-prose">{[view().computer, view().name, view().configuration].filter(Boolean).join(" · ")}</p>
    <Show when={view().notice}><PhoneNotice error={query().isError}>{view().notice}</PhoneNotice></Show>
    <Show when={error()}>{text => <PhoneNotice error>{text()}</PhoneNotice>}</Show>
    <Show when={view().configurationMessage}><PhoneNotice>{view().configurationMessage}</PhoneNotice></Show>
    <p class="pd-detail">{view().accessScope}</p>
    <PhoneRow title="Access" value={view().access} description={view().accessScope} icon="shield" disabled={!view().canChange || query().isFetching} onClick={() => void submit("access")}/>
    <PhoneRow title="Profile" value={view().profile} icon="user" onClick={() => props.go("account")}/>
    <PhoneRow title="Dot threads" icon="chat" value={detail.online() ? String(linked().length) : "Local"} onClick={() => props.go("threads")}/>
    <PhoneRow title="Permissions" value="Manage" icon="shield" onClick={() => props.go("setprivacy")}/>
    <PhoneRow title="Transport" value={view().transport} detail={view().connectionMessage}/>
    <Show when={view().executor}>{executor => <>
      <PhoneRow title="Computer" value={executor().label} detail={[executor().name, executor().readiness, executor().usableForTasks, executor().message].filter(Boolean).join(" · ")}/>
      <Show when={executor().dotEnvironment}><p class="pd-detail">{executor().dotEnvironment}</p></Show>
      <Show when={status()?.computer?.state === "detached" || status()?.computer?.state === "attached"}>
        <Show when={status()?.computer?.target} fallback={<PhoneNotice>Refresh status to check this computer before changing its connection.</PhoneNotice>}>
          <Show when={status()?.computer?.state === "detached"} fallback={
            <PhoneButton tone="secondary" disabled={!view().canDetach || query().isFetching || !!review()} onClick={() => prepare("detach")}>{view().detachAction}</PhoneButton>
          }>
            <PhoneButton tone="secondary" disabled={!view().canAttach || query().isFetching || !!review()} onClick={() => prepare("attach")}>{view().attachAction}</PhoneButton>
          </Show>
          <Show when={review()} keyed>{request => <Confirm title={request.action === "attach" ? "Confirm computer change" : "Confirm computer detachment"}
            submit={request.action === "attach" ? "Use this computer" : "Detach this computer"} tone={request.action === "attach" ? "accent" : "danger"}
            disabled={query().isFetching || changing() || !bound(request)} onCancel={() => setReview(undefined)} onConfirm={() => void submit(request)}>
            <p>{request.name}</p><p>{request.action === "attach" ? view().attachScope : view().detachScope}</p>
          </Confirm>}</Show>
        </Show>
      </Show>
    </>}</Show>
    <PhoneRow title="Refresh status" icon="refresh" disabled={!detail.online() || changing() || query().isFetching} onClick={() => void query().refetch()}/>
  </div>
}

function Threads(props: PhoneProps) {
  const detail = useDetail(props)
  const [term, search] = createSignal("")
  const rows = createMemo(() => dotsSessions(detail.state().sessions.filter(row => !row.removed && !row.archived && !detail.state().hiddenSessionIDs?.includes(row.id))))
  const filtered = createMemo(() => rows().filter(row => `${row.title} ${row.id}`.toLowerCase().includes(term().toLowerCase().trim())))
  const selected = createMemo(() => props.id === "thread" ? rows().find(row => row.id === props.target.itemID) : undefined)
  return <>
    <p class="pd-prose">These are linked Sessions on this machine. Browse cloud threads with /dot-threads in the local terminal.</p>
    <Show when={!detail.online()}><PhoneNotice>Offline · showing the last reported Sessions.</PhoneNotice></Show>
    <Show when={selected()} fallback={<>
      <Show when={props.id === "thread" && props.target.itemID}><PhoneNotice>This linked Session is no longer listed.</PhoneNotice></Show>
      <Search label="Find a linked Session" value={term()} onChange={search}/>
      <PageList items={filtered()} fallback={<PhoneNotice>No matching linked Sessions in the current list.</PhoneNotice>}>{session => <PhoneRow title={session.title || session.id} detail={dateLabel(session.updatedAt)} value="Open" icon="chat" onClick={() => props.go("thread", { itemID: session.id, sessionID: session.id })}/>}</PageList>
    </>}>{session => <>
      <p class="pd-fact"><strong>{session().title || session().id}</strong>{dateLabel(session().updatedAt)} · {session().origin}</p>
      <PhoneRow title="Latest request" value="Inspect" icon="history" onClick={() => props.go("timeline", { sessionID: session().id })}/>
      <PhoneRow title="Linked session" value="Open" icon="chat" onClick={() => props.openSession(session().id)}/>
      <Show when={detail.view()?.id === session().id} fallback={<PhoneNotice>Open the linked chat to inspect pending access requests.</PhoneNotice>}>
        <PhoneRow title="Pending access" value="Review" icon="shield" onClick={() => props.go("reviews", { sessionID: session().id })}/>
      </Show>
    </>}</Show>
    <PhoneRow title="Dots connection" icon="sparkles" onClick={() => props.go("dots")}/>
  </>
}

export function Integrations(props: PhoneProps) {
  return <Switch>
    <Match when={props.id === "setintegrations"}><Switches {...props}/></Match>
    <Match when={props.id === "mcp"}><Mcp {...props}/></Match>
    <Match when={props.id === "dots"}><Dots {...props}/></Match>
    <Match when={props.id === "thread" || props.id === "threads"}><Threads {...props}/></Match>
  </Switch>
}
