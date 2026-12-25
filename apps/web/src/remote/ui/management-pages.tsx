import { BrowserTargetRow } from "./browser-target-row"
import { deviceAliasLimit, type ProviderAuthOperation, type RemoteDeviceInfo } from "@ycoding-ai/remote"
import { McpServersSection } from "./mcp-servers-section"
import type { McpTemplate } from "../mcp-servers"
import { createEffect, createMemo, createSignal, For, Match, onCleanup, onMount, Show, Switch, untrack, type JSX } from "solid-js"
import { createStore } from "solid-js/store"
import { pwaInstall } from "../../pwa/install"
import { appUpdate, type createAppUpdate } from "../../pwa/update"
import { Icon } from "../../ui/icon"
import { Modal } from "../../ui/modal"
import { catalogKey, type CatalogTarget, type CatalogView, type PluginKind, type SkillScopeKind, readCatalog } from "../catalog"
import { useRemote } from "../context"
import { dotsClient } from "../dots"
import type { LatencySample } from "../latency"
import { createProviderAuth, type ProviderAuthState } from "../provider-auth"
import { remoteKeys, usageRead, type QueryScope } from "../queries"
import { createRemoteQuery } from "../query"
import { MachineUpdateSection } from "./machine-update"
import type { MachineUpdateState } from "../update-state"
import { parseSessionStatus, type SkillScope } from "../store"
import type { RemoteRequestOutcome, RemoteTransportStatus } from "../transport"
import { dotsConnectionView, summarizeConnection, type RemoteConnectionState } from "../view-model"
import { navigateWorkspace } from "./composer-shortcuts"
import { SwitchControl } from "./switch-control"
import { KeyedRows } from "./keyed-rows"
import { DotsSwitch } from "./settings-v3-pages"
import { FocusScenery } from "./workspace-overview"
import {
  browserTargetSummary,
  createSkillsSessionController,
  deviceLine,
  deviceSummary,
  dotsSessions,
  filterMcpItems,
  mcpKindWord,
  filterPluginCatalog,
  filterSkills,
  flattenProviderAccounts,
  groupProviders,
  providerLine,
  skillLine,
  skillMode,
  skillSourceLabel,
  skillFilterLabel,
  readingTime,
  summarizeLatencyStale,
  workloadRows,
  routesShown,
  type DiagnosticRow,
  type WorkloadReading,
  type SkillFilterMode,
} from "./management-pages-model"
import { ProviderLogo } from "./provider-logo"
import { AppSettings, DeviceSettings, LatencySettings, MachineSettings } from "./settings"
import { managementPages, settingsPages, type SettingsPageInfo } from "./settings-navigation"

export function createManagementNavigation() {
  const [state, set] = createStore({
    providerQuery: "",
    providerFilter: "all" as "all" | "connected" | "available",
    provider: "",
    account: "",
    mcpQuery: "",
    mcp: "",
    skillQuery: "",
    skillFilter: "all" as SkillFilterMode,
    skill: "",
    pluginQuery: "",
    plugin: "",
    machineQuery: "",
    machineFilter: "all" as "all" | "online" | "offline" | "revoked",
    machine: "",
  })
  return { state, set }
}

export type ManagementPageProps = {
  readonly navigation: ReturnType<typeof createManagementNavigation>
  readonly pageID: number
  readonly phoneLayout: boolean
  readonly target?: CatalogTarget
  readonly connect: (target: CatalogTarget, returnFocus: HTMLElement) => void
  readonly dots: (returnFocus: HTMLElement) => void
  readonly onOpenPage: (page: SettingsPageInfo, source: HTMLElement) => void
  readonly onOpenSession?: (sessionID: string) => void
  readonly update?: ReturnType<typeof createAppUpdate>
}

function readOnlyProviderAuthKey(
  connectionKind: RemoteConnectionState["kind"],
  transportKind: RemoteTransportStatus["kind"],
  scope: QueryScope | undefined,
  target: CatalogTarget | undefined,
): string {
  if (transportKind === "open" && connectionKind === "connected" && scope) {
    return target
      ? JSON.stringify(["ready", scope.deviceID, scope.generation, catalogKey(target)])
      : "no-target"
  }
  return connectionKind === "loading" || connectionKind === "connecting" || transportKind === "connecting" || transportKind === "reconnecting"
    ? "connecting"
    : "offline"
}

export function createReadOnlyProviderAuthController(options: {
  readonly scope: () => QueryScope | undefined
  readonly connectionKind: () => RemoteConnectionState["kind"]
  readonly transportKind: () => RemoteTransportStatus["kind"]
  readonly target: () => CatalogTarget | undefined
  readonly request: (scope: QueryScope, operation: ProviderAuthOperation, input: Readonly<Record<string, unknown>>) => Promise<RemoteRequestOutcome>
  readonly changed: (state: ProviderAuthState) => void
}) {
  let activeAuth: ReturnType<typeof createProviderAuth> | undefined
  let loadToken = 0
  let lastKey: string | undefined
  const readyScope = () =>
    options.transportKind() === "open" && options.connectionKind() === "connected" ? options.scope() : undefined
  const connecting = () => {
    const connection = options.connectionKind()
    const transport = options.transportKind()
    return connection === "loading" || connection === "connecting" || transport === "connecting" || transport === "reconnecting"
  }
  const load = (force: boolean) => {
    const owner = readyScope()
    const currentTarget = options.target()
    const nextKey = readOnlyProviderAuthKey(options.connectionKind(), options.transportKind(), owner, currentTarget)
    if (!force && nextKey === lastKey) return
    lastKey = nextKey
    const token = ++loadToken
    activeAuth?.dispose()
    activeAuth = undefined
    if (!owner) {
      options.changed(connecting()
        ? { phase: "loading", integrations: [] }
        : { phase: "failed", integrations: [], message: "Reconnect to the machine to load providers." })
      return
    }
    if (!currentTarget) {
      options.changed({
        phase: "failed",
        integrations: [],
        message: "Select a workspace or Session to inspect provider integrations.",
      })
      return
    }
    const auth = createProviderAuth({
      scope: owner,
      target: currentTarget,
      current: () =>
        token === loadToken &&
        options.scope()?.deviceID === owner.deviceID &&
        options.scope()?.generation === owner.generation &&
        options.transportKind() === "open" &&
        options.connectionKind() === "connected",
      request: (operation, input) => options.request(owner, operation, input),
      changed: (next) => { if (token === loadToken) options.changed(next) },
    })
    activeAuth = auth
    void auth.load()
  }
  const refreshProfile = (integrationID: string, profileName: string) => {
    if (!activeAuth) return
    void activeAuth.refresh(integrationID, profileName)
  }
  const dispose = () => {
    loadToken += 1
    lastKey = undefined
    activeAuth?.dispose()
    activeAuth = undefined
  }
  return { sync: () => load(false), reload: () => load(true), refreshProfile, dispose }
}

function useReadOnlyProviderAuth(target: () => CatalogTarget | undefined) {
  const remote = useRemote()
  const [state, setState] = createSignal<ProviderAuthState>({ phase: "loading", integrations: [] })
  const connectionKind = remote.select((current) => current.connection.kind)
  const transportKind = remote.select((current) => current.transport.kind)
  const readiness = createMemo(() => readOnlyProviderAuthKey(connectionKind(), transportKind(), remote.scope(), target()))
  const controller = createReadOnlyProviderAuthController({
    scope: () => remote.scope(),
    connectionKind,
    transportKind,
    target,
    request: (owner, operation, input) => remote.store.link.request(owner, operation, { input }),
    changed: setState,
  })
  createEffect(() => {
    readiness()
    untrack(() => controller.sync())
  })
  onCleanup(() => controller.dispose())
  return { state, reload: controller.reload, refreshProfile: controller.refreshProfile }
}

function useCatalogData(target: () => CatalogTarget | undefined) {
  const remote = useRemote()
  const ready = remote.select((current) => current.transport.kind === "open" && current.connection.kind === "connected")
  const catalog = (): CatalogView | undefined => {
    const current = target()
    return current ? remote.state().catalogs[catalogKey(current)] : undefined
  }
  createEffect(() => {
    const current = target()
    if (!current || !ready()) return
    const key = catalogKey(current)
    if (!untrack(() => remote.state().catalogs[key])) untrack(() => void remote.store.loadCatalog(current))
  })
  const refresh = () => {
    const current = target()
    if (!current || !ready()) return
    void remote.store.loadCatalog(current, { refresh: true })
  }
  return { catalog, refresh }
}

function SystemOverviewPage(props: ManagementPageProps): JSX.Element {
  const remote = useRemote()
  const state = () => remote.state()
  const reachable = () => state().activeDeviceID !== undefined && state().transport.kind === "open" && state().connection.kind === "connected"
  const monitoring = createRemoteQuery(remote.store.queryClient, () => remote.queries.monitoring(remote.scope(), reachable()))
  const monitor = () => usageRead(monitoring())
  const connection = () => summarizeConnection(state().connection)
  const activeDevice = () => state().devices.find((device) => device.id === state().activeDeviceID)
  const devices = () => deviceSummary(state().devices)
  const [latency, setLatency] = createSignal(remote.store.latency.snapshot())
  const latestSample = () => latency().samples.at(-1)
  const latestMs = () => {
    const sample = latestSample()
    if (!sample) return undefined
    const parsed = Date.parse(sample.at)
    return Number.isNaN(parsed) ? undefined : parsed
  }
  const freshness = () => summarizeLatencyStale(latestMs(), Date.now())
  const latestRequestMs = () => latency().samples.flatMap((sample) => sample.kind === "request" ? [sample.totalMs] : []).at(-1)
  const runningCount = () => state().sessions.filter((session) => session.running).length
  onMount(() => {
    const unsubscribe = remote.store.latency.subscribe(() => setLatency(remote.store.latency.snapshot()))
    onCleanup(unsubscribe)
  })
  return (
    <div class="mg-stack" data-management-page="101">
      <div class="mg-band focus-scenery">
        <FocusScenery />
        <span class="mg-band__kicker">{connection().label} · {state().transport.kind === "open" ? "Transport open" : state().transport.kind}</span>
        <h2 class="mg-band__title">{activeDevice() ? remote.deviceName(activeDevice()!) : "No machine selected"}</h2>
        <span class="mg-band__meta">Latest request {latestRequestMs() === undefined ? "not reported" : `${latestRequestMs()} ms`}</span>
      </div>
      <section class="mg-stack" aria-labelledby="mg-overview-list-heading">
        <h3 id="mg-overview-list-heading" class="mg-section-title">Manage</h3>
        <div class="mg-list mg-list--roomy" role="navigation" aria-label="Management tools">
          <For each={managementPages.slice(1)}>
            {(page) => (
              <button type="button" class="mg-row mg-row--roomy" onClick={(event) => props.onOpenPage(page, event.currentTarget)}>
                <span class="mg-row__icon" aria-hidden="true"><Icon name={page.icon} size={16} /></span>
                <span class="mg-row__copy">
                  <strong>{page.title}</strong>
                </span>
                <span class="mg-row__chevron" aria-hidden="true"><Icon name="chevron-right" size={15} /></span>
              </button>
            )}
          </For>
        </div>
      </section>
      <details class="mg-more"><summary>More</summary>
          <span class="mg-note">
            {state().sessionGroups.length} workspaces · {state().sessions.length} loaded Sessions · {runningCount()} running · {devices().online} online of {devices().active} active devices · {state().unhandledEvents} unhandled
            {freshness().ageSeconds !== undefined ? ` · latest sample ${freshness().ageSeconds}s ago${freshness().stale ? " (stale)" : ""}` : ""}
            {monitor().data ? ` · monitor ${monitor().data!.live.state}` : ""}
          </span>
      </details>
    </div>
  )
}

const pickedRows = 6

function PickList<T>(props: {
  readonly label: string
  readonly noun: string
  readonly items: readonly T[]
  readonly identity: (item: T) => string
  readonly selected: string | undefined
  readonly icon: (item: () => T) => JSX.Element
  readonly title: (item: T) => string
  readonly line: (item: T) => string
  readonly onSelect: (id: string) => void
}): JSX.Element {
  const [all, setAll] = createSignal(false)
  const shown = createMemo(() => {
    if (all() || props.items.length <= pickedRows) return props.items
    const head = props.items.slice(0, pickedRows)
    const chosen = props.items.find((item) => props.identity(item) === props.selected)
    if (!chosen || head.some((item) => props.identity(item) === props.selected)) return head
    return [...head.slice(0, -1), chosen]
  })
  return (
    <>
      <div class="mg-list" role="list" aria-label={props.label}>
        <KeyedRows rows={shown()} identity={props.identity}>
          {(item) => (
            <button type="button" class="mg-row mg-row--pick" aria-pressed={props.selected === props.identity(item())} onClick={() => { setAll(false); props.onSelect(props.identity(item())) }}>
              {props.icon(item)}
              <span class="mg-row__copy">
                <strong>{props.title(item())}</strong>
                <small>{props.line(item())}</small>
              </span>
              <span class="mg-row__trailing">
                <Show when={props.selected === props.identity(item())}>
                  <span class="mg-row__check" aria-hidden="true"><Icon name="check" size={15} /></span>
                </Show>
                <span class="mg-row__chevron" aria-hidden="true"><Icon name="chevron-right" size={15} /></span>
              </span>
            </button>
          )}
        </KeyedRows>
      </div>
      <Show when={props.items.length > pickedRows}>
        <button type="button" class="button button--ghost mg-list__all" aria-expanded={all()} onClick={() => setAll((open) => !open)}>
          {all() ? `Show fewer ${props.noun}` : `Show all ${props.items.length} ${props.noun}`}
        </button>
      </Show>
    </>
  )
}

function ProviderRegistryPage(props: ManagementPageProps): JSX.Element {
  const auth = useReadOnlyProviderAuth(() => props.target)
  const { catalog, refresh } = useCatalogData(() => props.target)
  const providers = createMemo(() => groupProviders(auth.state().integrations, catalog()))
  const filtered = createMemo(() => {
    const term = props.navigation.state.providerQuery.trim().toLowerCase()
    return providers().filter((item) => {
      if (props.navigation.state.providerFilter === "connected" && !item.connected) return false
      if (props.navigation.state.providerFilter === "available" && item.connected) return false
      if (!term) return true
      return `${item.name} ${item.id} ${item.methods.join(" ")}`.toLowerCase().includes(term)
    })
  })
  const selected = createMemo(() => filtered().find((item) => item.id === props.navigation.state.provider) ?? filtered()[0])
  return (
    <div class="mg-stack" data-management-page="102">
      <div class="mg-toolbar">
        <input type="search" class="mg-search" placeholder="Search providers" aria-label="Search providers" value={props.navigation.state.providerQuery} onInput={(event) => props.navigation.set("providerQuery", event.currentTarget.value)} />
      </div>
      <Show when={auth.state().phase === "loading"}><p class="mg-empty" role="status">Loading provider registry…</p></Show>
      <Show when={auth.state().message}>
        <p class="mg-note" role={auth.state().phase === "failed" ? "alert" : "status"}>{auth.state().message}</p>
      </Show>
      <Show when={filtered().length > 0} fallback={<Show when={auth.state().phase !== "loading"}><p class="mg-empty">No providers match the current filter.</p></Show>}>
        <PickList
          label="Provider registry"
          noun="providers"
          items={filtered()}
          identity={(item) => item.id}
          selected={selected()?.id}
          icon={(item) => <ProviderLogo providerID={item().id} />}
          title={(item) => item.name}
          line={providerLine}
          onSelect={(id) => props.navigation.set("provider", id)}
        />
      </Show>
      <Show when={selected()}>
        {(item) => (
          <section class="mg-detail" aria-label="Selected provider details">
            <h2>{item().name}</h2>
            <p class="mg-card__meta">{providerLine(item())}</p>
            <div class="mg-actions">
              <button type="button" class="button button--secondary button--small" onClick={(event) => {
                const target = managementPages.find((page) => page.id === 103)
                if (target) props.onOpenPage(target, event.currentTarget)
              }}>Manage accounts</button>
              <button type="button" class="button button--secondary button--small" onClick={() => navigateWorkspace(77)}>Choose model</button>
            </div>
            <div class="mg-row mg-row--pick">
              <span class="mg-row__copy">
                <strong>Connected</strong>
                <small id="mg-provider-connected">{item().connected ? "Disconnect in YCoding Desktop on the connected machine." : props.target ? "Turning this on opens the sign-in handoff." : "Select a workspace or Session to connect."}</small>
              </span>
              <SwitchControl label="Connected" describedBy="mg-provider-connected" checked={item().connected} disabled={item().connected || !props.target} onToggle={(source) => { if (props.target) props.connect(props.target, source) }} />
            </div>
            <Show when={props.target}>
              {(target) => <button type="button" class="button button--secondary button--small mg-detail__add" onClick={(event) => props.connect(target(), event.currentTarget)}><Icon name="plus" size={14} />Add provider</button>}
            </Show>
            <details class="mg-more"><summary>More</summary>
              <dl>
                <dt>Provider ID</dt><dd>{item().id}</dd>
                <dt>Status</dt><dd>{item().connected ? "Connected" : "Not connected"}</dd>
                <dt>Models</dt><dd>{item().modelCount}</dd>
                <dt>Profiles</dt><dd>{item().profileCount}</dd>
                <dt>Auth methods</dt><dd>{item().methods.length > 0 ? item().methods.join(", ") : "None advertised"}</dd>
              </dl>
            </details>
          </section>
        )}
      </Show>
      <Show when={!selected() ? props.target : undefined}>
        {(target) => <button type="button" class="button button--secondary button--small mg-detail__add" onClick={(event) => props.connect(target(), event.currentTarget)}><Icon name="plus" size={14} />Add provider</button>}
      </Show>
      <p class="mg-note">Configure custom provider endpoints on the connected machine.</p>
      <details class="mg-more"><summary>More</summary>
        <div class="mg-toolbar">
        <div class="mg-filters" role="group" aria-label="Filter providers">
          <For each={["all", "connected", "available"] as const}>
            {(mode) => (
              <button type="button" aria-pressed={props.navigation.state.providerFilter === mode} onClick={() => props.navigation.set("providerFilter", mode)}>
                {mode === "all" ? "All" : mode === "connected" ? "Connected" : "Available"}
              </button>
            )}
          </For>
        </div>
        <button type="button" class="button button--secondary" onClick={() => { auth.reload(); refresh() }}>Refresh</button>
        </div>
      </details>
    </div>
  )
}

function ProviderAccountsPage(props: ManagementPageProps): JSX.Element {
  const auth = useReadOnlyProviderAuth(() => props.target)
  const accounts = createMemo(() => flattenProviderAccounts(auth.state().integrations))
  const selected = createMemo(() => accounts().find((item) => item.key === props.navigation.state.account) ?? accounts()[0])
  return (
    <div class="mg-stack" data-management-page="103">
      <p class="mg-note">Credentials stay on the machine. Opening this page reads profile status only and never mutates accounts.</p>
      <div class="mg-toolbar">
        <button type="button" class="button button--secondary" disabled={auth.state().phase === "loading" || auth.state().phase === "sending"} onClick={() => auth.reload()}>Refresh profiles</button>
        <Show when={props.target}>
          {(target) => <button type="button" class="button button--primary" onClick={(event) => props.connect(target(), event.currentTarget)}>Connect or replace profile</button>}
        </Show>
      </div>
      <Show when={auth.state().phase === "loading"}><p class="mg-empty" role="status">Reading provider accounts…</p></Show>
      <Show when={auth.state().message}>
        <p class="mg-note" role={auth.state().phase === "failed" ? "alert" : "status"}>{auth.state().message}</p>
      </Show>
      <Show when={accounts().length > 0} fallback={<Show when={auth.state().phase !== "loading"}><p class="mg-empty">No provider profiles are registered on this machine.</p></Show>}>
        <div class="mg-list" role="list" aria-label="Provider accounts">
          <For each={accounts()}>
            {(item) => (
              <div class="mg-row">
                <button type="button" class="mg-row__copy" aria-pressed={selected()?.key === item.key} onClick={() => props.navigation.set("account", item.key)}>
                  <strong>{item.profileName}{item.active ? " (provider default)" : ""}</strong>
                  <small>{item.integrationName} · {item.kind} · {item.state}</small>
                </button>
                <div class="mg-row__actions">
                  <Show when={item.canRefresh}>
                    <button type="button" class="button button--secondary button--small" disabled={auth.state().phase === "sending"} onClick={() => auth.refreshProfile(item.integrationID, item.profileName)}>Refresh</button>
                  </Show>
                  <Show when={item.canReconnect ? props.target : undefined}>
                    {(target) => <button type="button" class="button button--small" onClick={(event) => props.connect(target(), event.currentTarget)}>Reconnect</button>}
                  </Show>
                </div>
              </div>
            )}
          </For>
        </div>
      </Show>
      <Show when={selected()}>
        {(item) => (
          <section class="mg-detail" aria-label="Selected profile details">
            <label class="field"><span class="field__label">Display name</span><input class="input" value={item().profileName} readOnly /></label>
            <div class="mg-row">
              <span class="mg-row__copy"><strong>Connection method</strong></span>
              <select aria-label="Connection method" disabled><option>{item().kind}</option></select>
            </div>
            <p class="mg-note">Continue in the provider’s sign-in window. Rename and disconnect in YCoding Desktop on the connected machine.</p>
            <div class="mg-actions">
              <button type="button" class="button button--primary" disabled>Save name</button>
              <Show when={props.target}>{(target) => <button type="button" class="button button--secondary" onClick={(event) => props.connect(target(), event.currentTarget)}>Connect account</button>}</Show>
              <button type="button" class="button button--danger" disabled>Disconnect</button>
            </div>
            <details class="mg-more"><summary>More</summary>
            <dl>
              <dt>Integration</dt><dd>{item().integrationName}</dd>
              <dt>Status</dt><dd>{item().state}</dd>
              <dt>Default</dt><dd>{item().active ? "Yes" : "No"}</dd>
              <Show when={item().message}><dt>Detail</dt><dd>{item().message}</dd></Show>
            </dl>
            </details>
          </section>
        )}
      </Show>
    </div>
  )
}

function McpServersPage(props: ManagementPageProps): JSX.Element {
  const { catalog, refresh } = useCatalogData(() => props.target)
  const [templates, setTemplates] = createSignal<readonly McpTemplate[]>()
  const [reload, setReload] = createSignal(0)
  const items = createMemo(() => filterMcpItems(catalog(), templates(), props.navigation.state.mcpQuery))
  const selected = createMemo(() => items().find((item) => item.key === props.navigation.state.mcp) ?? items()[0])
  return (
    <div class="mg-stack" data-management-page="104">
      <div class="mg-toolbar">
        <input type="search" class="mg-search" placeholder="Search resources, templates and folders" aria-label="Search resources, templates and folders" value={props.navigation.state.mcpQuery} onInput={(event) => props.navigation.set("mcpQuery", event.currentTarget.value)} />
        <button type="button" class="button button--secondary" disabled={!props.target} onClick={() => { refresh(); setReload((count) => count + 1) }}>Refresh catalog</button>
      </div>
      <Show when={!props.target}><p class="mg-empty" role="status">Select a workspace or Session to inspect advertised MCP resources and templates.</p></Show>
      <Show when={catalog()?.status === "loading"}><p class="mg-empty" role="status">Loading workspace catalog…</p></Show>
      <Show when={catalog()?.status === "error" || catalog()?.status === "unsupported"}>
        <p class="mg-note" role="alert">{catalog()?.message ?? "Catalog is unavailable for this machine."}</p>
      </Show>
      <Show when={catalog()?.status === "ready" || items().length > 0}>
        <Show when={items().length > 0} fallback={<p class="mg-empty">No MCP resources, templates or reference folders match.</p>}>
          <div class="mg-list" role="list" aria-label="MCP resources, templates and reference folders">
            <For each={items()}>
              {(item) => (
                <button type="button" class="mg-row" aria-pressed={selected()?.key === item.key} onClick={() => props.navigation.set("mcp", item.key)}>
                  <Icon name="plug" size={16} />
                  <span class="mg-row__copy">
                    <strong>{item.name}</strong>
                    <small>{item.uri}</small>
                  </span>
                  <span class="mg-row__meta">{item.server ? `${mcpKindWord[item.kind]} · ${item.server}` : mcpKindWord[item.kind]}</span>
                </button>
              )}
            </For>
          </div>
        </Show>
      </Show>
      <Show when={selected()}>
        {(item) => (
          <section class="mg-detail" aria-label="Selected MCP item">
            <h2>{item().name}</h2>
            <dl>
              <dt>Kind</dt><dd>{mcpKindWord[item().kind]}</dd>
              <Show when={item().server}><dt>Server</dt><dd>{item().server}</dd></Show>
              <dt>{item().kind === "template" ? "URI template" : "URI"}</dt><dd><code>{item().uri}</code></dd>
              <dt>Description</dt><dd>{item().description ?? "No description advertised."}</dd>
            </dl>
          </section>
        )}
      </Show>
      <McpServersSection target={props.target} reload={reload()} onTemplates={setTemplates} />
    </div>
  )
}

function skillScopeLabel(scope: SkillScopeKind | undefined): string {
  if (scope === "project") return "Project"
  if (scope === "global") return "Global"
  return "Not specified"
}

function skillInvocationLabel(slash: boolean, autoinvoke: boolean | undefined): string {
  const base = slash ? "Slash command" : "Skill"
  if (autoinvoke === true) return `${base} · Auto-invoke`
  if (autoinvoke === false) return `${base} · Manual only`
  return base
}

function SkillsPage(props: ManagementPageProps): JSX.Element {
  const remote = useRemote()
  const { catalog, refresh } = useCatalogData(() => props.target)
  const controller = createSkillsSessionController({
    scope: (): SkillScope | undefined => {
      const state = remote.state()
      if (state.connection.kind !== "connected" || !state.activeDeviceID || !state.activeSessionID || state.view?.id !== state.activeSessionID) return undefined
      return { sessionID: state.activeSessionID, deviceID: state.activeDeviceID, generation: state.generation }
    },
    skillRevision: () => remote.state().view?.skillRevision ?? 0,
    canActivate: () => remote.state().transport.kind === "open" && remote.state().activeSessionID !== undefined,
    readSessionSkills: (owner, signal) => remote.store.readSessionSkills(owner, signal),
    activateSkill: (skillID) => remote.store.activateSkill(skillID),
  })
  const items = createMemo(() => filterSkills(catalog(), controller.sessionSkills(), props.navigation.state.skillQuery, props.navigation.state.skillFilter))
  const selected = createMemo(() => items().find((item) => item.id === props.navigation.state.skill) ?? items()[0])
  const sessionStateText = (active: boolean, conflict: boolean, conflictingWith: readonly string[]) => {
    if (!controller.scope()) return "No active Session"
    if (controller.sessionSkillsError()) return "Could not read Session skills"
    if (!controller.sessionSkills()) return "Checking…"
    if (conflict) return `Active (conflicts with ${conflictingWith.join(", ")})`
    return active ? "Active in Session" : "Inactive"
  }
  const conflictStateText = (conflict: boolean, conflictingWith: readonly string[]) => {
    if (!controller.scope()) return "No active Session"
    if (controller.sessionSkillsError()) return "Could not check Session conflicts"
    if (!controller.sessionSkills()) return "Checking…"
    return conflict ? `Active Session conflict with ${conflictingWith.join(", ")}` : "None reported"
  }
  return (
    <div class="mg-stack" data-management-page="105">
      <div class="mg-toolbar mg-toolbar--stacked">
        <input type="search" class="mg-search mg-search--full" placeholder="Search installed skills" aria-label="Search installed skills" value={props.navigation.state.skillQuery} onInput={(event) => props.navigation.set("skillQuery", event.currentTarget.value)} />
      </div>
      <Show when={!props.target}><p class="mg-empty" role="status">Select a workspace or Session to inspect installed skills.</p></Show>
      <Show when={controller.sessionSkillsError()}><p class="mg-note" role="alert">{controller.sessionSkillsError()}</p></Show>
      <Show when={catalog()?.status === "loading"}><p class="mg-empty" role="status">Loading skills…</p></Show>
      <Show when={catalog()?.status === "error" || catalog()?.status === "unsupported"}>
        <p class="mg-note" role="alert">{catalog()?.message ?? "Could not load workspace skills."}</p>
      </Show>
      <Show when={catalog()?.status === "ready"}>
        <Show when={items().length > 0} fallback={<p class="mg-empty">No skills match the current filter.</p>}>
          <PickList
            label="Installed skills"
            noun="skills"
            items={items()}
            identity={(skill) => skill.id}
            selected={selected()?.id}
            icon={() => <span class="mg-row__glyph" aria-hidden="true"><Icon name="layers" size={17} /></span>}
            title={(skill) => skill.name}
            line={skillLine}
            onSelect={(id) => props.navigation.set("skill", id)}
          />
        </Show>
      </Show>
      <Show when={selected()}>
        {(skill) => (
          <section class="mg-detail" aria-label="Selected skill details">
            <h2>{skill().name}</h2>
            <p class="mg-card__meta">{`${skillMode(skill())} · ${skillSourceLabel(skill().source) ?? "source not reported"}`}</p>
            <p class="mg-card__meta">{`Source · ${skillSourceLabel(skill().source) ?? "not reported"} · ${skill().scope ? `${skillScopeLabel(skill().scope)} scope` : "scope not reported"}`}</p>
            <Show when={items().some((entry) => entry.conflict)}>
              <button type="button" class="button button--secondary button--small mg-detail__wide" onClick={() => navigateWorkspace(95)}>Skill conflict</button>
            </Show>
            <div class="mg-row mg-row--pick">
              <span class="mg-row__copy"><strong>Enabled for this project</strong></span>
              <span class="mg-row__meta">Status not reported</span>
            </div>
            <div class="mg-row mg-row--pick">
              <span class="mg-row__copy">
                <strong>Active in this Session</strong>
                <small id="mg-skill-active">{controller.scope() && controller.sessionSkills() && !controller.sessionSkillsError() ? "This page can turn a skill on for the Session, not off." : sessionStateText(skill().active, skill().conflict, skill().conflictingWith)}</small>
              </span>
              <Show when={controller.scope() && controller.sessionSkills() && !controller.sessionSkillsError()}>
                <SwitchControl label="Active in this Session" describedBy="mg-skill-active" checked={skill().active} disabled={skill().active || controller.activating() || remote.state().transport.kind !== "open"} onToggle={() => void controller.activate(skill().id)} />
              </Show>
            </div>
            <Show when={controller.activationStatus()}><p class="mg-note" role="status">{controller.activationStatus()}</p></Show>
            <details class="mg-more"><summary>More</summary>
              <dl>
                <dt>Skill ID</dt><dd><code>{skill().id}</code></dd>
                <dt>Source</dt><dd>{skillSourceLabel(skill().source) ?? "Not advertised"}</dd>
                <dt>Scope</dt><dd>{skillScopeLabel(skill().scope)}</dd>
                <dt>Invocation</dt><dd>{skillInvocationLabel(skill().slash, skill().autoinvoke)}</dd>
                <dt>Session state</dt><dd>{sessionStateText(skill().active, skill().conflict, skill().conflictingWith)}</dd>
                <dt>Conflict</dt><dd>{conflictStateText(skill().conflict, skill().conflictingWith)}</dd>
                <dt>Description</dt><dd>{skill().description ?? "No description advertised."}</dd>
              </dl>
            </details>
          </section>
        )}
      </Show>
      <p class="mg-note">To add, edit or remove installed skills, open Skills on the connected machine. Turn an available skill on for an active Session above.</p>
      <details class="mg-more"><summary>More</summary>
        <div class="mg-toolbar">
        <div class="mg-toolbar__row">
          <div class="mg-filters" role="group" aria-label="Filter skills">
            <For each={["all", "active", "slash", "conflicts"] as const}>
              {(entry) => (
                <button type="button" aria-pressed={props.navigation.state.skillFilter === entry} onClick={() => props.navigation.set("skillFilter", entry)}>
                  {skillFilterLabel(entry, controller.sessionSkills(), controller.sessionSkillsError())}
                </button>
              )}
            </For>
          </div>
          <button type="button" class="button button--secondary" disabled={!props.target} onClick={() => { refresh(); controller.refresh() }}>Refresh</button>
        </div>
        </div>
      </details>
    </div>
  )
}

function pluginKindLabel(kind: PluginKind | undefined): string | undefined {
  if (kind === "builtin") return "Built-in"
  if (kind === "extension") return "Extension"
  return undefined
}

function pluginToolsSummary(tools: readonly string[] | undefined): string {
  if (tools === undefined) return "Tools not advertised"
  if (tools.length === 0) return "No tools"
  return tools.length === 1 ? "1 tool" : `${tools.length} tools`
}

function PluginsPage(props: ManagementPageProps): JSX.Element {
  const { catalog, refresh } = useCatalogData(() => props.target)
  const items = createMemo(() => filterPluginCatalog(catalog(), props.navigation.state.pluginQuery))
  const selected = createMemo(() => items().find((item) => item.key === props.navigation.state.plugin) ?? items()[0])
  return (
    <div class="mg-stack" data-management-page="106">
      <div class="mg-toolbar mg-toolbar--stacked">
        <input type="search" class="mg-search mg-search--full" placeholder="Search installed plugins" aria-label="Search installed plugins" value={props.navigation.state.pluginQuery} onInput={(event) => props.navigation.set("pluginQuery", event.currentTarget.value)} />
      </div>
      <Show when={!props.target}><p class="mg-empty" role="status">Select a workspace or Session to inspect installed plugins.</p></Show>
      <Show when={catalog()?.status === "loading"}><p class="mg-empty" role="status">Loading plugins…</p></Show>
      <Show when={catalog()?.status === "error" || catalog()?.status === "unsupported"}>
        <p class="mg-note" role="alert">{catalog()?.message ?? "Could not load plugins."}</p>
      </Show>
      <Show when={catalog()?.status === "ready"}>
        <Show when={catalog()?.plugins !== undefined} fallback={<p class="mg-empty">This machine did not advertise a plugin inventory.</p>}>
          <Show when={items().length > 0} fallback={<p class="mg-empty">{props.navigation.state.pluginQuery.trim() ? "No plugins match the current filter." : "No plugins are installed."}</p>}>
            <div class="mg-list mg-list--roomy" role="list" aria-label="Installed plugins">
              <For each={items()}>
                {(item) => {
                  const isSelected = () => selected()?.key === item.key
                  const kindLabel = pluginKindLabel(item.kind)
                  const toolsLabel = pluginToolsSummary(item.tools)
                  return (
                    <button type="button" class="mg-row mg-row--roomy" aria-pressed={isSelected()} onClick={() => props.navigation.set("plugin", item.key)}>
                      <span class="mg-row__icon" aria-hidden="true"><Icon name="package" size={16} /></span>
                      <span class="mg-row__copy">
                        <strong>{item.id}</strong>
                        <small>{kindLabel ? `${kindLabel} · ${toolsLabel}` : toolsLabel}</small>
                      </span>
                      <span class="mg-row__trailing">
                        <span class="mg-row__meta">read-only</span>
                        <Show when={isSelected()}>
                          <span class="mg-row__check" aria-hidden="true"><Icon name="check" size={15} /></span>
                        </Show>
                        <span class="mg-row__chevron" aria-hidden="true"><Icon name="chevron-right" size={15} /></span>
                      </span>
                    </button>
                  )
                }}
              </For>
            </div>
          </Show>
        </Show>
      </Show>
      <Show when={selected()}>
        {(item) => (
          <section class="mg-detail" aria-label="Selected plugin details">
            <h2>{item().id}</h2>
            <dl>
              <dt>Plugin ID</dt><dd><code>{item().id}</code></dd>
              <dt>Kind</dt><dd>{pluginKindLabel(item().kind) ?? "Not advertised"}</dd>
              <dt>Mode</dt><dd>Read-only (managed on connected machine)</dd>
              <dt>Tools</dt><dd>{item().tools === undefined ? "Tools not advertised" : item().tools!.length > 0 ? item().tools!.join(", ") : "None (0 tools)"}</dd>
            </dl>
          </section>
        )}
      </Show>
      <p class="mg-note">Installed plugins are read-only here; to configure, install or remove installed plugins, open Plugins on the connected machine.</p>
      <details class="mg-more"><summary>More</summary>
        <div class="mg-toolbar">
        <div class="mg-toolbar__row">
          <button type="button" class="button button--secondary" disabled={!props.target} onClick={refresh}>Refresh</button>
        </div>
        </div>
      </details>
    </div>
  )
}

function DotsManagementPage(props: ManagementPageProps): JSX.Element {
  const remote = useRemote()
  const scope = () => remote.state().transport.kind === "open" ? remote.scope() : undefined
  const key = () => scope() ? remoteKeys.dots(scope()!) : ["remote", "dots", "idle"] as const
  const query = createRemoteQuery(remote.store.queryClient, () => {
    const owner = scope()
    return {
      queryKey: key(),
      enabled: owner !== undefined,
      staleTime: 0,
      retry: false,
      queryFn: ({ signal }: { signal: AbortSignal }) => dotsClient(remote.store.link, owner!).get(signal),
    }
  })
  const view = createMemo(() => {
    const result = query()
    return dotsConnectionView({
      status: result.data,
      computer: remote.state().devices.find((device) => device.id === remote.state().activeDeviceID)?.name,
      online: scope() !== undefined,
      loading: result.isPending,
      refreshing: result.isFetching && result.data !== undefined,
      pending: false,
      error: result.isError ? result.error.message : undefined,
    })
  })
  const linkedSessions = createMemo(() => dotsSessions(remote.state().sessions))
  return (
    <div class="mg-stack" data-management-page="107">
      <div class="mg-band focus-scenery">
        <FocusScenery />
        <span class="mg-band__kicker">Linked assistant</span>
        <h2 class="mg-band__title">{view().name ?? "Not linked"}</h2>
      </div>
      <DotsSwitch label="Available to this workspace" />
      <Show when={view().notice}><p class="mg-note" role={query().isError ? "alert" : "status"}>{view().notice}</p></Show>
      <section class="mg-stack" aria-label="Dots-origin Sessions">
        <Show when={linkedSessions().length > 0} fallback={<p class="mg-empty">No loaded Sessions originated from Dots.</p>}>
          <div class="mg-list" role="list">
            <For each={linkedSessions()}>
              {(session) => (
                <button type="button" class="mg-row" data-session-id={session.id} onClick={() => {
                  if (props.onOpenSession) props.onOpenSession(session.id)
                  else navigateWorkspace(4)
                }}>
                  <Icon name="chat" size={16} />
                  <span class="mg-row__copy">
                    <strong>{session.title}</strong>
                    <small>{session.origin === "dots-executor" ? "From Dots executor" : "Dots (unattributed)"}</small>
                  </span>
                  <span class="mg-row__meta">{new Date(session.updatedAt).toLocaleString()}</span>
                </button>
              )}
            </For>
          </div>
        </Show>
      </section>
      <button type="button" class="button button--secondary" onClick={() => navigateWorkspace(60)}>Integration settings</button>
      <details class="mg-more"><summary>More</summary>
      <p class="mg-note">{view().transport} · {view().configuration}</p>
      <div class="mg-actions">
        <button type="button" class="button button--secondary" disabled={!scope() || query().isFetching} onClick={() => void query().refetch({ cancelRefetch: false })}>Refresh status</button>
        <button type="button" class="button button--primary" onClick={(event) => props.dots(event.currentTarget)}>Open Dots connection</button>
      </div>
      <section class="mg-detail" aria-label="Dots connection facts">
        <h2>Connection details</h2>
        <dl>
          <dt>Computer</dt><dd>{view().computer ?? "None selected"}</dd>
          <dt>Profile</dt><dd>{view().profile}</dd>
          <dt>Access</dt><dd>{view().access}</dd>
          <dt>Transport</dt><dd>{view().transport}</dd>
          <Show when={view().executor}><dt>Executor</dt><dd>{view().executor?.label}</dd></Show>
          <Show when={view().executor?.usableForTasks}><dt>Dots tasks</dt><dd>{view().executor?.usableForTasks}</dd></Show>
        </dl>
      </section>
      <p class="mg-note">Open Dots on the connected machine to read and reply to threads.</p>
      </details>
    </div>
  )
}

function BrowserTargetsPage(): JSX.Element {
  const remote = useRemote()
  const summary = createMemo(() => browserTargetSummary(remote.state().interaction, remote.state().transport.kind))
  const [search, setSearch] = createSignal("")
  const [chosen, setChosen] = createSignal("chrome")
  const live = (id: string) => (summary().entry ?? "chrome") === id
  const targets = () => [
    { id: "chrome", name: "Chrome", detail: live("chrome") ? summary().label : "No active target" },
    { id: "tab", name: "New tab", detail: live("tab") ? summary().label : "Open in paired browser" },
    { id: "isolated", name: "Isolated browser", detail: live("isolated") ? summary().label : "Separate browsing data" },
  ]
  const shown = () => targets().filter((target) => target.name.toLowerCase().includes(search().trim().toLowerCase()))
  const current = () => targets().find((target) => target.id === chosen())!
  return (
    <div class="mg-stack" data-management-page="108">
      <input type="search" class="input" aria-label="Search browser" placeholder="Search browser" value={search()} onInput={(event) => setSearch(event.currentTarget.value)} />
      <div class="mg-list" role="list" aria-label="Browser targets">
        <For each={shown()} fallback={<p class="mg-empty">No browser targets match.</p>}>{(target) => (
          <BrowserTargetRow name={target.name} detail={target.detail} chosen={chosen() === target.id} onChoose={() => setChosen(target.id)} />
        )}</For>
      </div>
      <section class="mg-detail" aria-label="Selected browser target">
        <h2>{current().name}</h2>
        <p class="mg-note">{live(chosen()) ? `${summary().state} · ${summary().detail}` : chosen() === "chrome" ? "No active target" : chosen() === "tab" ? "Opens a YCoding-owned tab when requested from Live Control." : "Requires runtime support on the connected machine."}</p>
        <Show when={live(chosen())}>
          <div class="mg-row">
            <span class="mg-row__copy"><strong>Active</strong><small>Start or stop control from Live Control.</small></span>
            <SwitchControl label="Active" checked={summary().state === "active"} disabled onToggle={() => {}} />
          </div>
        </Show>
      </section>
      <details class="mg-more"><summary>More</summary>
      <div class="mg-actions">
        <button type="button" class="button button--primary" onClick={() => navigateWorkspace(116)}>Open Live Control</button>
        <button type="button" class="button button--secondary" onClick={() => navigateWorkspace(115)}>Mac setup</button>
      </div>
      <p class="mg-note">Target loss pauses control without reconnecting. Uses an approved tab in your Chrome extension.</p>
      </details>
    </div>
  )
}

function DeviceCard(props: { readonly device: RemoteDeviceInfo; readonly line: string; readonly openSettings: (source: HTMLElement) => void }): JSX.Element {
  const remote = useRemote()
  const [name, setName] = createSignal<string>()
  const [saving, setSaving] = createSignal(false)
  const [error, setError] = createSignal<string>()
  const [forget, setForget] = createSignal<HTMLElement>()
  let rename: HTMLButtonElement | undefined
  const revoked = () => props.device.status === "revoked"
  const active = () => props.device.id === remote.state().activeDeviceID
  const stop = () => {
    setName(undefined)
    setError(undefined)
    queueMicrotask(() => rename?.focus())
  }
  const save = async () => {
    if (saving()) return
    const alias = (name() ?? "").trim()
    setSaving(true)
    setError(undefined)
    const result = await remote.store.setDeviceAlias(props.device.id, alias === "" || alias === props.device.name ? null : alias)
    setSaving(false)
    if (!result.ok) {
      setError(`${result.message}. Refresh the account before retrying.`)
      return
    }
    stop()
  }
  const revoke = async (close: () => void) => {
    if (saving()) return
    setSaving(true)
    setError(undefined)
    const result = await remote.store.revokeDevice(props.device.id)
    setSaving(false)
    if (!result.ok) {
      setError(result.message)
      return
    }
    close()
    queueMicrotask(() => document.querySelector<HTMLElement>('[data-management-page="109"] .mg-row--pick[aria-pressed="true"]')?.focus())
  }
  return (
    <section class="mg-detail" aria-label="Selected device">
      <h2>{remote.deviceName(props.device)}</h2>
      <p class="mg-card__meta">{`${props.line} · platform not reported`}</p>
      <div class="mg-actions">
        <Show when={!active() && !revoked() && props.device.online}>
          <button type="button" class="button button--primary button--small" onClick={() => remote.store.connect(props.device.id)}>Connect</button>
        </Show>
        <button type="button" class="button button--secondary button--small" onClick={() => navigateWorkspace(67)}>Pair a device</button>
        <button type="button" class="button button--secondary button--small" onClick={(event) => props.openSettings(event.currentTarget)}>Machine settings</button>
      </div>
      <div class="mg-row mg-row--pick">
        <span class="mg-row__copy"><strong>Paired device</strong><small id="mg-device-paired">{revoked() ? "Revoked. Pair a device to add it again." : "Turning this off forgets the pairing after you confirm."}</small></span>
        <SwitchControl label="Paired device" describedBy="mg-device-paired" checked={!revoked()} disabled={revoked() || saving()} onToggle={(source) => setForget(source)} />
      </div>
      <Show when={name() !== undefined} fallback={
        <button ref={rename} type="button" class="button button--secondary button--small mg-detail__add" disabled={revoked()}
          onClick={(event) => {
            const card = event.currentTarget.closest("section")
            setName(remote.deviceName(props.device))
            queueMicrotask(() => {
              const input = card?.querySelector("input")
              input?.focus()
              input?.select()
            })
          }}>Rename device</button>
      }>
        <form class="mg-actions" aria-busy={saving()} onSubmit={(event) => { event.preventDefault(); void save() }}
          onKeyDown={(event) => { if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); stop() } }}>
          <input class="input mg-detail__name" aria-label={`Name for ${props.device.name}`} value={name() ?? ""} maxLength={deviceAliasLimit} disabled={saving()} onInput={(event) => setName(event.currentTarget.value)} />
          <button type="submit" class="button button--primary button--small" disabled={saving()}>{saving() ? "Saving…" : "Save"}</button>
          <button type="button" class="button button--ghost button--small" disabled={saving()} onClick={stop}>Cancel</button>
        </form>
      </Show>
      <Show when={error() && !forget()}><p class="mg-note" role="alert">{error()}</p></Show>
      <Show when={forget()} keyed>
        {(source) => {
          let close: (() => void) | undefined
          return <Modal class="overlay--confirm" label="Forget this device" returnFocus={source} onClose={() => { setForget(undefined); setError(undefined) }} requestClose={(handoff) => { close = handoff }}>
            <p>{`Forget ${remote.deviceName(props.device)}? It loses access to this account and must be paired again.`}</p>
            <Show when={error()}><p class="settings__hint" role="alert">{error()}</p></Show>
            <div class="device-cleanup-actions">
              <button type="button" class="button button--secondary" onClick={() => close?.()}>Cancel</button>
              <button type="button" class="button button--danger" disabled={saving()} onClick={() => void revoke(() => close?.())}>{saving() ? "Forgetting…" : "Forget device"}</button>
            </div>
          </Modal>
        }}
      </Show>
    </section>
  )
}

function MachineManagerPage(props: ManagementPageProps): JSX.Element {
  const remote = useRemote()
  const counts = createMemo(() => deviceSummary(remote.state().devices))
  const [refreshing, setRefreshing] = createSignal(false)
  const refreshDevices = async () => {
    if (refreshing()) return
    setRefreshing(true)
    await remote.store.load().finally(() => setRefreshing(false))
  }
  const openMachineSettings = (source: HTMLElement) => {
    const page = settingsPages.find((entry) => entry.id === 59)
    if (page) {
      props.onOpenPage(page, source)
      return
    }
    navigateWorkspace(59)
  }
  const listed = createMemo(() => {
    const state = remote.state()
    const mode = props.navigation.state.machineFilter
    const term = props.navigation.state.machineQuery.trim().toLowerCase()
    return state.devices.filter((device) => {
      const kept = mode === "all" ? device.status === "active" || device.id === state.activeDeviceID
        : mode === "revoked" ? device.status === "revoked" : device.status === "active" && device.online === (mode === "online")
      return kept && (!term || `${remote.deviceName(device)} ${device.name} ${device.id}`.toLowerCase().includes(term))
    })
  })
  const selected = createMemo(() =>
    listed().find((device) => device.id === props.navigation.state.machine) ??
    listed().find((device) => device.id === remote.state().activeDeviceID) ??
    listed()[0])
  const line = (device: RemoteDeviceInfo) => deviceLine(device, remote.state().activeDeviceID)
  return (
    <div class="mg-stack" data-management-page="109">
      <div class="mg-toolbar mg-toolbar--stacked">
        <input
          type="search"
          class="mg-search mg-search--full"
          placeholder="Search devices"
          aria-label="Search devices"
          value={props.navigation.state.machineQuery}
          onInput={(event) => props.navigation.set("machineQuery", event.currentTarget.value)}
        />
      </div>
      <Show when={listed().length > 0} fallback={<p class="mg-empty" role="status">{remote.state().devices.length === 0 ? "No devices are paired." : "No devices match the current filter."}</p>}>
        <PickList
          label="Devices"
          noun="devices"
          items={listed()}
          identity={(device) => device.id}
          selected={selected()?.id}
          icon={() => <span class="mg-row__glyph" aria-hidden="true"><Icon name="monitor" size={17} /></span>}
          title={(device) => remote.deviceName(device)}
          line={line}
          onSelect={(id) => props.navigation.set("machine", id)}
        />
      </Show>
      <KeyedRows rows={selected() ? [selected()!] : []} identity={(device) => device.id}>
        {(device) => <DeviceCard device={device()} line={line(device())} openSettings={openMachineSettings} />}
      </KeyedRows>
      <Show when={!selected()}>
        <div class="mg-actions"><button type="button" class="button button--secondary button--small" onClick={() => navigateWorkspace(67)}>Pair a device</button></div>
      </Show>
      <details class="mg-more"><summary>More</summary>
      <MachineSettings
        phoneLayout={props.phoneLayout}
        compact
        filterQuery={props.navigation.state.machineQuery}
        statusFilter={props.navigation.state.machineFilter}
        showRefresh={false}
      />
      <DeviceSettings showRefresh={false} />
      <div class="mg-stats">
        <div class="mg-stat"><span class="mg-stat__label">Active</span><span class="mg-stat__value">{counts().active}</span></div>
        <div class="mg-stat"><span class="mg-stat__label">Online</span><span class="mg-stat__value">{counts().online}</span></div>
        <div class="mg-stat"><span class="mg-stat__label">Offline</span><span class="mg-stat__value">{counts().offline}</span></div>
        <div class="mg-stat"><span class="mg-stat__label">Revoked</span><span class="mg-stat__value">{counts().revoked}</span></div>
      </div>
        <div class="mg-toolbar__row">
          <div class="mg-filters" role="group" aria-label="Filter devices">
            <For each={["all", "online", "offline", "revoked"] as const}>
              {(mode) => (
                <button
                  type="button"
                  aria-pressed={props.navigation.state.machineFilter === mode}
                  onClick={() => props.navigation.set("machineFilter", mode)}
                >
                  {mode === "all" ? "All" : mode === "online" ? "Online" : mode === "offline" ? "Offline" : "Revoked"}
                </button>
              )}
            </For>
          </div>
          <div class="mg-actions">
            <button
              type="button"
              class="button button--secondary"
              aria-label="Refresh"
              disabled={refreshing()}
              aria-busy={refreshing()}
              onClick={() => void refreshDevices()}
            >
              {refreshing() ? "Refreshing…" : "Refresh"}
            </button>
          </div>
        </div>
      </details>
    </div>
  )
}

export function formatMemoryBytes(bytes: number | undefined): string {
  if (bytes === undefined || !Number.isFinite(bytes) || bytes < 0) return "Memory not reported"
  if (bytes < 1024) return `${Math.round(bytes)} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KiB`
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MiB`
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GiB`
}

export function formatCpuPercent(pct: number | undefined): string {
  if (pct === undefined || !Number.isFinite(pct) || pct < 0) return "CPU not reported"
  return `${pct.toFixed(1)}%`
}

export function roundTripSeries(samples: readonly LatencySample[], nowMs: number): {
  readonly points: readonly { readonly x: number; readonly y: number; readonly ms: number }[]
  readonly latestMs: number | undefined
  readonly maxMs: number
} {
  const windowMs = 60_000
  const cutoff = nowMs - windowMs
  const recent = samples
    .flatMap((sample) => {
      if (sample.kind !== "request") return []
      const atMs = Date.parse(sample.at)
      if (!Number.isFinite(atMs) || atMs < cutoff || atMs > nowMs || !Number.isFinite(sample.totalMs) || sample.totalMs < 0) return []
      return [{ atMs, ms: sample.totalMs }]
    })
    .sort((a, b) => a.atMs - b.atMs)
  if (recent.length === 0) return { points: [], latestMs: undefined, maxMs: 0 }
  const maxMs = Math.max(...recent.map((item) => item.ms), 0)
  const scale = maxMs > 0 ? maxMs : 1
  return {
    points: recent.map((item) => ({
      x: ((item.atMs - cutoff) / windowMs) * 100,
      y: 100 - (item.ms / scale) * 100,
      ms: item.ms,
    })),
    latestMs: recent.at(-1)?.ms,
    maxMs,
  }
}

function RuntimeDiagnosticsPage(): JSX.Element {
  const remote = useRemote()
  const reachable = () => remote.state().activeDeviceID !== undefined && remote.state().transport.kind === "open" && remote.state().connection.kind === "connected"
  const monitoring = createRemoteQuery(remote.store.queryClient, () => remote.queries.monitoring(remote.scope(), reachable()))
  const monitor = () => usageRead(monitoring())
  const incidents = createRemoteQuery(remote.store.queryClient, () => remote.queries.incidentReport(remote.scope(), reachable(), { group: "model", limit: 10 }))
  const incidentData = () => usageRead(incidents())
  const activity = createRemoteQuery(remote.store.queryClient, () => {
    const scope = remote.scope()
    const sessionID = remote.state().activeSessionID
    return {
      queryKey: [...remoteKeys.scope(scope ?? { deviceID: "", generation: 0 }), "diagnostics-activity", sessionID ?? ""],
      enabled: scope !== undefined && reachable(),
      retry: false,
      refetchOnMount: "always" as const,
      refetchOnWindowFocus: false,
      refetchOnReconnect: false,
      queryFn: async (): Promise<WorkloadReading> => {
        const read = async (operation: "session.status" | "session.team.shell.list" | "session.subagent.list" | "catalog.get", id?: string) => {
          const outcome = await remote.store.link.request(scope!, operation, { ...(id === undefined ? {} : { sessionID: id }), timeoutMs: 5_000 })
          return outcome.status === "ok" ? outcome.value : undefined
        }
        const [status, shells, subagents] = await Promise.all([
          read("session.status"),
          sessionID === undefined ? undefined : read("session.team.shell.list", sessionID),
          sessionID === undefined ? undefined : read("session.subagent.list", sessionID),
        ])
        const parsed = parseSessionStatus(status)
        if (parsed === undefined) throw new Error("The machine did not report its active Sessions.")
        const list: unknown = typeof shells === "object" && shells !== null ? Reflect.get(shells, "data") : undefined
        const summary: unknown = typeof subagents === "object" && subagents !== null ? Reflect.get(subagents, "summary") : undefined
        const active: unknown = typeof summary === "object" && summary !== null ? Reflect.get(summary, "active") : undefined
        const state = remote.state()
        const sessions = [...state.sessions, ...(state.carouselSessions ?? []), ...(state.selectedSessionInfo === undefined ? [] : [state.selectedSessionInfo])]
        const defaults = await Promise.all([...parsed.running]
          .filter((id) => sessions.some((session) => session.id === id && session.model === undefined))
          .slice(0, routesShown)
          .map(async (id) => {
            const catalog = readCatalog(await read("catalog.get", id))
            return [id, catalog === undefined ? "failed" as const : { agents: catalog.agents, defaultModel: catalog.defaultModel }] as const
          }))
        return {
          defaults: Object.fromEntries(defaults),
          at: Date.now(),
          running: [...parsed.running],
          waiting: [...parsed.attention].filter((id) => !parsed.failed.has(id) && !parsed.lost.has(id)).length,
          ...(sessionID === undefined ? {} : { open: {
            ...(typeof shells === "object" && shells !== null && Array.isArray(list) ? {
              shells: list.filter((shell) => typeof shell === "object" && shell !== null && Reflect.get(shell, "status") === "running").length,
              shellsPartial: (Reflect.get(shells, "running_truncated") ?? Reflect.get(shells, "truncated")) === true,
            } : {}),
            ...(typeof active === "number" ? { subagents: active } : {}),
          } }),
        }
      },
    }
  })
  const [snapshot, setSnapshot] = createSignal(remote.store.latency.snapshot())
  const [nowMs, setNowMs] = createSignal(Date.now())
  onMount(() => {
    const unsubscribe = remote.store.latency.subscribe(() => {
      setSnapshot(remote.store.latency.snapshot())
      setNowMs(Date.now())
    })
    const timer = window.setInterval(() => {
      setNowMs(Date.now())
      if (document.visibilityState !== "visible" || !reachable()) return
      void activity().refetch({ cancelRefetch: false })
      void monitoring().refetch({ cancelRefetch: false })
    }, 5_000)
    onCleanup(() => {
      unsubscribe()
      window.clearInterval(timer)
    })
  })
  const latest = () => snapshot().samples.at(-1)
  const chart = () => roundTripSeries(snapshot().samples, nowMs())
  const polylinePoints = () => chart().points.map((point) => `${point.x.toFixed(1)},${point.y.toFixed(1)}`).join(" ")
  const freshness = () => {
    const sample = latest()
    const parsed = sample ? Date.parse(sample.at) : Number.NaN
    return summarizeLatencyStale(Number.isNaN(parsed) ? undefined : parsed, nowMs())
  }
  const latestTotal = () => {
    const sample = latest()
    if (!sample) return "No sample yet"
    return sample.kind === "request" ? `${Math.round(sample.totalMs)} ms` : `${Math.round(sample.durationMs)} ms`
  }
  const recentSamples = () => [...snapshot().samples].slice(-8).reverse()
  const running = () => remote.state().sessions.filter((session) => session.running).length
  const diagnostics = () => {
    const state = remote.state()
    return workloadRows({
      reading: activity().data,
      sessions: [...state.sessions, ...(state.carouselSessions ?? []), ...(state.selectedSessionInfo === undefined ? [] : [state.selectedSessionInfo])],
      connected: reachable(),
      now: nowMs(),
    })
  }
  const monitoringReading = () => {
    const observed = monitor().data?.live.observedAtMs
    return observed === undefined ? "not reported" : readingTime(observed, nowMs(), reachable())
  }
  const drop = () => remote.state().lastRelayDrop
  const latestRequestMs = () => snapshot().samples.flatMap((sample) => sample.kind === "request" && nowMs() - Date.parse(sample.at) <= 60_000 ? [sample.totalMs] : []).at(-1)
  return (
    <div class="mg-stack" data-management-page="110">
      <section class="mg-detail" aria-label="Round trip">
        <h2 class="mg-band__title">{latestRequestMs() === undefined ? "Round trip not reported" : `${latestRequestMs()} ms`}</h2>
        <p class="mg-note">Round trip · last 60 seconds</p>
        <Show when={chart().points.length > 0}>
          <svg class="mg-chart" viewBox="0 0 100 100" preserveAspectRatio="none" role="img" aria-label="Round-trip samples in the last 60 seconds">
            <polyline points={polylinePoints()} />
          </svg>
        </Show>
      </section>
      <div class="mg-list mg-list--roomy">
        <For each={[
          { label: "Transport", value: remote.state().transport.kind === "open" ? "Open" : remote.state().transport.kind },
          { label: "Projection delay", value: "Delay not reported" },
          { label: "Active streams", value: "Stream count not reported" },
          { label: "Last interruption", value: drop() ? "Relay connection dropped" : "No interruption reported" },
        ]}>
          {(row) => <div class="mg-row mg-row--roomy"><span class="mg-row__icon" aria-hidden="true"><Icon name="usage" size={16} /></span><span class="mg-row__copy"><strong>{row.label}</strong><small>{row.value}</small></span></div>}
        </For>
      </div>
      <For each={[
        { title: "Workload", rows: [{ label: "Monitoring reading", value: monitoringReading() }, ...diagnostics().workload] },
        { title: "Routing", rows: diagnostics().routing },
      ]}>
        {(group) => (
          <section class="mg-detail" aria-label={group.title}>
            <h2>{group.title}</h2>
            <dl>
              <For each={group.rows}>
                {(row: DiagnosticRow) => <><dt>{row.label}</dt><dd>{row.note === undefined ? row.value : `${row.value} · ${row.note}`}</dd></>}
              </For>
            </dl>
          </section>
        )}
      </For>
      <div class="mg-actions">
        <button type="button" class="button button--secondary" onClick={() => void remote.store.load()}>Reconnect</button>
        <button type="button" class="button button--secondary" onClick={() => navigateWorkspace(61)}>Diagnostic preferences</button>
      </div>
      <details class="mg-more"><summary>More</summary>
      <section class="mg-detail" aria-label="Round-trip latency">
        <div class="mg-toolbar">
          <h2>Round-trip latency</h2>
          <span class="mg-row__meta">{chart().latestMs !== undefined ? `${Math.round(chart().latestMs!)} ms latest · peak ${Math.round(chart().maxMs)} ms` : "Last 60s"}</span>
        </div>
        <Show when={chart().points.length > 0} fallback={<p class="mg-empty">No round-trip samples in the last 60 seconds.</p>}>
          <svg class="mg-chart" viewBox="0 0 100 100" preserveAspectRatio="none" role="img" aria-label="Round-trip latency in the last 60 seconds">
            <polyline points={polylinePoints()} />
          </svg>
        </Show>
      </section>
      <div class="mg-stats">
        <div class="mg-stat"><span class="mg-stat__label">Transport</span><span class="mg-stat__value">{remote.state().transport.kind}</span></div>
        <div class="mg-stat"><span class="mg-stat__label">Latest sample</span><span class="mg-stat__value">{latestTotal()}</span></div>
        <div class="mg-stat"><span class="mg-stat__label">Running</span><span class="mg-stat__value">{running()}</span></div>
        <div class="mg-stat"><span class="mg-stat__label">Unhandled</span><span class="mg-stat__value">{remote.state().unhandledEvents}</span></div>
      </div>
      <Show when={freshness().ageSeconds !== undefined}>
        <p class={freshness().stale ? "mg-note mg-tone-warn" : "mg-note"} role="status">
          Last reading {freshness().ageSeconds}s ago{freshness().stale ? " (stale — trigger activity or refresh saved samples below)." : "."}
        </p>
      </Show>
      <Show when={drop()}>
        {(item) => <p class="mg-note mg-tone-error" role="alert">Last relay drop: code {item().code} — {item().reason}</p>}
      </Show>
      <section class="mg-detail" aria-label="Runtime monitoring">
        <div class="mg-toolbar">
          <h2>Machine monitoring</h2>
          <button type="button" class="button button--secondary button--small" disabled={!reachable() || monitoring().fetchStatus === "fetching"} onClick={() => void monitoring().refetch()}>Refresh monitoring</button>
        </div>
        <Show when={reachable() && monitor().data} fallback={<p class="mg-empty" role="status">{!reachable() ? "Reconnect to read machine monitoring." : monitor().status === "unsupported" ? "Monitoring is unsupported on this machine." : monitor().status === "error" ? monitor().message : "Loading monitoring…"}</p>}>
          {(data) => (
            <dl>
              <dt>Live state</dt><dd>{data().live.state}</dd>
              <dt>Observed</dt><dd>{new Date(data().live.observedAtMs).toLocaleString()}</dd>
              <dt>Memory</dt><dd>{formatMemoryBytes(data().live.rssBytes)}</dd>
              <dt>CPU</dt><dd>{formatCpuPercent(data().live.cpuPct)}</dd>
              <Show when={data().tasks}>{(tasks) => <><dt>Managed tasks</dt><dd>{tasks().availability}{tasks().nonterminal !== undefined ? ` · ${tasks().nonterminal} nonterminal` : ""}</dd></>}</Show>
              <Show when={data().provider}>{(provider) => <><dt>Provider P95</dt><dd>{provider().totalP95Ms !== undefined ? `${provider().totalP95Ms} ms` : "No timing sample"}</dd></>}</Show>
              <dt>Historical rows</dt><dd>{data().historical.rows.length} rows · {data().historical.incidents.length} incident groups</dd>
            </dl>
          )}
        </Show>
      </section>
      <section class="mg-detail" aria-label="Model incident summary">
        <div class="mg-toolbar">
          <h2>Model incidents</h2>
          <button type="button" class="button button--secondary button--small" disabled={!reachable() || incidents().fetchStatus === "fetching"} onClick={() => void incidents().refetch()}>Refresh incidents</button>
        </div>
        <Show when={reachable() && incidentData().data} fallback={<p class="mg-empty" role="status">{!reachable() ? "Reconnect to read model incidents." : incidentData().status === "unsupported" ? "Incident reporting is unsupported on this machine." : incidentData().status === "error" ? incidentData().message : "Loading incident report…"}</p>}>
          {(report) => (
            <Show when={report().rows.length > 0} fallback={<p class="mg-empty">No model incidents reported.</p>}>
              <div class="mg-list" role="list">
                <For each={report().rows}>
                  {(row) => (
                    <div class="mg-row">
                      <span class="mg-row__copy">
                        <strong>{row.providerID}/{row.modelID}</strong>
                        <small>Last seen {new Date(row.last).toLocaleString()}</small>
                      </span>
                      <span class="mg-row__meta">{`${row.fallbacks} fallback · ${row.escalated} escalated · ${row.rejected} rejected`}</span>
                    </div>
                  )}
                </For>
              </div>
            </Show>
          )}
        </Show>
      </section>
      <Show when={recentSamples().length > 0} fallback={<p class="mg-empty">No latency samples recorded in this tab yet.</p>}>
        <div class="mg-list" role="list" aria-label="Recent latency samples">
          <For each={recentSamples()}>
            {(sample) => (
              <div class="mg-row">
                <span class="mg-row__copy">
                  <strong>{sample.kind === "request" ? sample.operation : sample.kind === "client" ? sample.metric : "Long task"}</strong>
                  <small>{new Date(sample.at).toLocaleString()}</small>
                </span>
                <span class="mg-row__meta">
                  {sample.kind === "request" ? `${sample.outcome} · ${Math.round(sample.totalMs)} ms` : `${Math.round(sample.durationMs)} ms`}
                </span>
              </div>
            )}
          </For>
        </div>
      </Show>
      <LatencySettings />
      </details>
    </div>
  )
}

function UpdatesPage(props: { readonly update?: ReturnType<typeof createAppUpdate> }): JSX.Element {
  const currentUpdate = () => props.update ?? appUpdate
  const statusLabel = () => {
    if (currentUpdate().applying()) return "Updating…"
    if (currentUpdate().pending() && currentUpdate().blocked()) return "Waiting on unsent work"
    if (currentUpdate().pending() && currentUpdate().dismissed()) return "Update waiting"
    if (currentUpdate().pending()) return "Update ready"
    return "No update waiting"
  }
  const statusDetail = () => {
    if (currentUpdate().applying()) return "Reloading this page when the update is ready."
    if (currentUpdate().pending() && currentUpdate().blocked()) return "Send or clear your unsent work, then update."
    if (currentUpdate().pending() && currentUpdate().dismissed()) return "Banner deferred. Apply it here when ready."
    if (currentUpdate().pending()) return "Reloads this page. Connected machines keep running."
    return "No newer Web client build is waiting in this tab."
  }
  return (
    <div class="mg-stack" data-management-page="111">
      <div class="mg-band focus-scenery">
        <FocusScenery />
        <span class="mg-band__kicker">Web client</span>
        <h2 class="mg-band__title">{pwaInstall.isInstalled() ? "Installed app" : "Browser"}</h2>
        <span class="mg-band__meta">This browser's own build, and the update state of the connected machine.</span>
      </div>
      <section class="mg-detail" aria-label="Web client update status">
        <h2>Web client update</h2>
        <p class="mg-note" role="status">{statusLabel()}</p>
        <p class="mg-note">{statusDetail()}</p>
        <Show when={currentUpdate().pending()}>
          <div class="mg-actions">
            <Show when={!currentUpdate().applying() && !currentUpdate().dismissed()}>
              <button type="button" class="button button--secondary button--small" onClick={() => currentUpdate().dismiss()}>Later</button>
            </Show>
            <button type="button" class="button button--primary button--small" disabled={currentUpdate().applying()} onClick={() => currentUpdate().apply()}>{currentUpdate().applying() ? "Updating…" : "Update"}</button>
          </div>
        </Show>
      </section>
      <MachineUpdate />
      <AppSettings />
    </div>
  )
}

function MachineUpdate(): JSX.Element {
  const remote = useRemote()
  const reachable = () => remote.state().transport.kind === "open" && remote.state().connection.kind === "connected"
  const query = createRemoteQuery(remote.store.queryClient, () => remote.queries.machineUpdate(remote.scope(), reachable()))
  const state = (): MachineUpdateState => (!reachable() ? { read: "idle" } : query().data ?? { read: "loading" })
  return <MachineUpdateSection state={state()} />
}

export function ManagementPage(props: ManagementPageProps): JSX.Element {
  return (
    <Switch>
      <Match when={props.pageID === 101}><SystemOverviewPage {...props} /></Match>
      <Match when={props.pageID === 102}><ProviderRegistryPage {...props} /></Match>
      <Match when={props.pageID === 103}><ProviderAccountsPage {...props} /></Match>
      <Match when={props.pageID === 104}><McpServersPage {...props} /></Match>
      <Match when={props.pageID === 105}><SkillsPage {...props} /></Match>
      <Match when={props.pageID === 106}><PluginsPage {...props} /></Match>
      <Match when={props.pageID === 107}><DotsManagementPage {...props} /></Match>
      <Match when={props.pageID === 108}><BrowserTargetsPage /></Match>
      <Match when={props.pageID === 109}><MachineManagerPage {...props} /></Match>
      <Match when={props.pageID === 110}><RuntimeDiagnosticsPage /></Match>
      <Match when={props.pageID === 111}><UpdatesPage update={props.update} /></Match>
    </Switch>
  )
}
