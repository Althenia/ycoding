import { createEffect, createMemo, createSignal, For, Match, onCleanup, onMount, Show, Switch, type JSX } from "solid-js"
import { createStore } from "solid-js/store"
import { pwaInstall } from "../../pwa/install"
import { Icon } from "../../ui/icon"
import { catalogKey, type CatalogTarget, type CatalogView, type PluginKind, type SkillScopeKind, type SkillSource } from "../catalog"
import { useRemote } from "../context"
import { dotsClient } from "../dots"
import { createProviderAuth, type ProviderAuthState } from "../provider-auth"
import { remoteKeys, usageRead } from "../queries"
import { createRemoteQuery } from "../query"
import type { SkillScope } from "../store"
import { dotsConnectionView, summarizeConnection } from "../view-model"
import { navigateWorkspace } from "./composer-shortcuts"
import {
  browserTargetSummary,
  createSkillsSessionController,
  deviceSummary,
  dotsSessions,
  filterMcpItems,
  filterPluginCatalog,
  filterSkills,
  flattenProviderAccounts,
  groupProviders,
  skillFilterLabel,
  summarizeLatencyStale,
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
}

function useReadOnlyProviderAuth(target: () => CatalogTarget | undefined) {
  const remote = useRemote()
  const [state, setState] = createSignal<ProviderAuthState>({ phase: "loading", integrations: [] })
  let activeAuth: ReturnType<typeof createProviderAuth> | undefined
  const scope = () => remote.state().transport.kind === "open" ? remote.scope() : undefined
  const load = () => {
    const owner = scope()
    const currentTarget = target()
    activeAuth?.dispose()
    activeAuth = undefined
    if (!owner || !currentTarget) {
      setState({
        phase: "failed",
        integrations: [],
        message: !owner ? "Reconnect to the machine to load providers." : "Select a workspace or Session to inspect provider integrations.",
      })
      return
    }
    const auth = createProviderAuth({
      scope: owner,
      target: currentTarget,
      current: () => remote.scope()?.deviceID === owner.deviceID && remote.scope()?.generation === owner.generation && remote.state().transport.kind === "open",
      request: (operation, input) => remote.store.link.request(owner, operation, { input }),
      changed: setState,
    })
    activeAuth = auth
    void auth.load()
  }
  createEffect(() => {
    scope()?.deviceID
    scope()?.generation
    const t = target()
    if (t) catalogKey(t)
    load()
    onCleanup(() => {
      activeAuth?.dispose()
      activeAuth = undefined
    })
  })
  const refreshProfile = (integrationID: string, profileName: string) => {
    if (!activeAuth) return
    void activeAuth.refresh(integrationID, profileName)
  }
  return { state, reload: load, refreshProfile }
}

function useCatalogData(target: () => CatalogTarget | undefined) {
  const remote = useRemote()
  const catalog = (): CatalogView | undefined => {
    const current = target()
    return current ? remote.state().catalogs[catalogKey(current)] : undefined
  }
  createEffect(() => {
    const current = target()
    if (!current || remote.state().transport.kind !== "open") return
    if (!catalog()) void remote.store.loadCatalog(current)
  })
  const refresh = () => {
    const current = target()
    if (!current || remote.state().transport.kind !== "open") return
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
  const runningCount = () => state().sessions.filter((session) => session.running).length
  onMount(() => {
    const unsubscribe = remote.store.latency.subscribe(() => setLatency(remote.store.latency.snapshot()))
    onCleanup(unsubscribe)
  })
  return (
    <div class="mg-stack" data-management-page="101">
      <div class="mg-band mg-band--landscape">
        <div class="mg-band__landscape" aria-hidden="true" />
        <div class="mg-band__body">
          <span class="mg-band__kicker">{connection().label} · {state().transport.kind === "open" ? "Transport open" : state().transport.kind}</span>
          <h2 class="mg-band__title">{activeDevice() ? remote.deviceName(activeDevice()!) : "No machine selected"}</h2>
          <span class="mg-band__meta">
            {state().sessionGroups.length} workspaces · {state().sessions.length} loaded Sessions · {runningCount()} running · {devices().online} online of {devices().active} active devices · {state().unhandledEvents} unhandled
            {freshness().ageSeconds !== undefined ? ` · latest sample ${freshness().ageSeconds}s ago${freshness().stale ? " (stale)" : ""}` : ""}
            {monitor().data ? ` · monitor ${monitor().data!.live.state}` : ""}
          </span>
        </div>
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
                  <small>{page.terms.split(" ").slice(0, 4).join(" · ")}</small>
                </span>
                <span class="mg-row__chevron" aria-hidden="true"><Icon name="chevron-right" size={15} /></span>
              </button>
            )}
          </For>
        </div>
      </section>
    </div>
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
        <Show when={props.target}>
          {(target) => <button type="button" class="button button--primary" onClick={(event) => props.connect(target(), event.currentTarget)}>Connect provider</button>}
        </Show>
      </div>
      <Show when={auth.state().phase === "loading"}><p class="mg-empty" role="status">Loading provider registry…</p></Show>
      <Show when={auth.state().message}>
        <p class="mg-note" role={auth.state().phase === "failed" ? "alert" : "status"}>{auth.state().message}</p>
      </Show>
      <Show when={filtered().length > 0} fallback={<Show when={auth.state().phase !== "loading"}><p class="mg-empty">No providers match the current filter.</p></Show>}>
        <div class="mg-list" role="list" aria-label="Provider registry">
          <For each={filtered()}>
            {(item) => (
              <button type="button" class="mg-row" aria-pressed={selected()?.id === item.id} onClick={() => props.navigation.set("provider", item.id)}>
                <ProviderLogo providerID={item.id} />
                <span class="mg-row__copy">
                  <strong>{item.name}</strong>
                  <small>{item.methods.length > 0 ? item.methods.join(" · ") : "Configured on machine or catalog"}</small>
                </span>
                <span class="mg-row__meta">
                  <span class={item.connected ? "mg-tone-ok" : undefined}>{item.connected ? "Connected" : "Available"}</span>
                  {` · ${item.modelCount} models · ${item.profileCount} profiles`}
                </span>
              </button>
            )}
          </For>
        </div>
      </Show>
      <Show when={selected()}>
        {(item) => (
          <section class="mg-detail" aria-label="Selected provider details">
            <h2>{item().name}</h2>
            <dl>
              <dt>Provider ID</dt><dd>{item().id}</dd>
              <dt>Status</dt><dd>{item().connected ? "Connected" : "Not connected"}</dd>
              <dt>Models</dt><dd>{item().modelCount}</dd>
              <dt>Profiles</dt><dd>{item().profileCount}</dd>
              <dt>Auth methods</dt><dd>{item().methods.length > 0 ? item().methods.join(", ") : "None advertised"}</dd>
            </dl>
            <div class="mg-actions">
              <button type="button" class="button button--secondary" onClick={(event) => {
                const target = managementPages.find((page) => page.id === 103)
                if (target) props.onOpenPage(target, event.currentTarget)
              }}>Manage accounts</button>
              <Show when={props.target}>
                {(target) => <button type="button" class="button" onClick={(event) => props.connect(target(), event.currentTarget)}>Open authentication handoff</button>}
              </Show>
            </div>
          </section>
        )}
      </Show>
      <p class="mg-note">Configure custom provider endpoints on the connected machine.</p>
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
            <h2>{item().profileName}</h2>
            <dl>
              <dt>Integration</dt><dd>{item().integrationName}</dd>
              <dt>Auth kind</dt><dd>{item().kind}</dd>
              <dt>Status</dt><dd>{item().state}</dd>
              <dt>Default</dt><dd>{item().active ? "Yes" : "No"}</dd>
              <Show when={item().message}><dt>Detail</dt><dd>{item().message}</dd></Show>
            </dl>
          </section>
        )}
      </Show>
      <p class="mg-note">To rename a profile, make it the default or disconnect it, open Provider accounts in YCoding Desktop on the connected machine.</p>
    </div>
  )
}

function McpServersPage(props: ManagementPageProps): JSX.Element {
  const { catalog, refresh } = useCatalogData(() => props.target)
  const items = createMemo(() => filterMcpItems(catalog(), props.navigation.state.mcpQuery))
  const selected = createMemo(() => items().find((item) => item.key === props.navigation.state.mcp) ?? items()[0])
  return (
    <div class="mg-stack" data-management-page="104">
      <div class="mg-toolbar">
        <input type="search" class="mg-search" placeholder="Search resources and templates" aria-label="Search resources and templates" value={props.navigation.state.mcpQuery} onInput={(event) => props.navigation.set("mcpQuery", event.currentTarget.value)} />
        <button type="button" class="button button--secondary" disabled={!props.target} onClick={refresh}>Refresh catalog</button>
      </div>
      <Show when={!props.target}><p class="mg-empty" role="status">Select a workspace or Session to inspect advertised MCP resources and templates.</p></Show>
      <Show when={catalog()?.status === "loading"}><p class="mg-empty" role="status">Loading workspace catalog…</p></Show>
      <Show when={catalog()?.status === "error" || catalog()?.status === "unsupported"}>
        <p class="mg-note" role="alert">{catalog()?.message ?? "Catalog is unavailable for this machine."}</p>
      </Show>
      <Show when={catalog()?.status === "ready"}>
        <Show when={items().length > 0} fallback={<p class="mg-empty">No MCP resources or reference templates match.</p>}>
          <div class="mg-list" role="list" aria-label="MCP resources and templates">
            <For each={items()}>
              {(item) => (
                <button type="button" class="mg-row" aria-pressed={selected()?.key === item.key} onClick={() => props.navigation.set("mcp", item.key)}>
                  <Icon name="plug" size={16} />
                  <span class="mg-row__copy">
                    <strong>{item.name}</strong>
                    <small>{item.uri}</small>
                  </span>
                  <span class="mg-row__meta">{item.kind === "resource" ? "Resource" : "Template"}</span>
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
              <dt>Kind</dt><dd>{item().kind}</dd>
              <dt>URI</dt><dd><code>{item().uri}</code></dd>
              <dt>Description</dt><dd>{item().description ?? "No description advertised."}</dd>
            </dl>
          </section>
        )}
      </Show>
      <p class="mg-note">To add or disconnect an MCP server, open MCP servers in YCoding Desktop on the connected machine.</p>
    </div>
  )
}

function skillSourceLabel(source: SkillSource | undefined): string {
  if (source === "builtin") return "Built-in"
  if (source === "project") return "Project"
  if (source === "global") return "Global"
  if (source === "directory") return "Directory"
  if (source === "url") return "URL"
  return "Not advertised"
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
    if (controller.sessionSkillsError()) return "Unavailable"
    if (!controller.sessionSkills()) return "Checking…"
    if (conflict) return `Active (conflicts with ${conflictingWith.join(", ")})`
    return active ? "Active in Session" : "Inactive"
  }
  const conflictStateText = (conflict: boolean, conflictingWith: readonly string[]) => {
    if (!controller.scope()) return "No active Session"
    if (controller.sessionSkillsError()) return "Unavailable"
    if (!controller.sessionSkills()) return "Checking…"
    return conflict ? `Active Session conflict with ${conflictingWith.join(", ")}` : "None reported"
  }
  return (
    <div class="mg-stack" data-management-page="105">
      <div class="mg-toolbar mg-toolbar--stacked">
        <input type="search" class="mg-search mg-search--full" placeholder="Search installed skills" aria-label="Search installed skills" value={props.navigation.state.skillQuery} onInput={(event) => props.navigation.set("skillQuery", event.currentTarget.value)} />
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
      <Show when={!props.target}><p class="mg-empty" role="status">Select a workspace or Session to inspect installed skills.</p></Show>
      <Show when={controller.sessionSkillsError()}><p class="mg-note" role="alert">{controller.sessionSkillsError()}</p></Show>
      <Show when={catalog()?.status === "loading"}><p class="mg-empty" role="status">Loading skills…</p></Show>
      <Show when={catalog()?.status === "error" || catalog()?.status === "unsupported"}>
        <p class="mg-note" role="alert">{catalog()?.message ?? "Could not load workspace skills."}</p>
      </Show>
      <Show when={catalog()?.status === "ready"}>
        <Show when={items().length > 0} fallback={<p class="mg-empty">No skills match the current filter.</p>}>
          <div class="mg-list mg-list--roomy" role="list" aria-label="Installed skills">
            <For each={items()}>
              {(skill) => {
                const isSelected = () => selected()?.id === skill.id
                return (
                  <button type="button" class="mg-row mg-row--roomy" aria-pressed={isSelected()} onClick={() => props.navigation.set("skill", skill.id)}>
                    <span class="mg-row__icon" aria-hidden="true"><Icon name="list" size={16} /></span>
                    <span class="mg-row__copy">
                      <strong>{skill.name}</strong>
                      <small>
                        {skill.conflict ? <span class="mg-tone-warn">Conflict · </span> : skill.active ? <span class="mg-tone-ok">Active · </span> : undefined}
                        {skill.id}
                        {skill.source ? ` · ${skillSourceLabel(skill.source)}` : ""}
                      </small>
                    </span>
                    <span class="mg-row__trailing">
                      <span class="mg-row__meta">{skill.active ? "Active" : skill.slash ? "Slash" : "Skill"}</span>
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
      <Show when={selected()}>
        {(skill) => (
          <section class="mg-detail" aria-label="Selected skill details">
            <h2>{skill().name}</h2>
            <dl>
              <dt>Skill ID</dt><dd><code>{skill().id}</code></dd>
              <dt>Source</dt><dd>{skillSourceLabel(skill().source)}</dd>
              <dt>Scope</dt><dd>{skillScopeLabel(skill().scope)}</dd>
              <dt>Invocation</dt><dd>{skillInvocationLabel(skill().slash, skill().autoinvoke)}</dd>
              <dt>Session state</dt><dd>{sessionStateText(skill().active, skill().conflict, skill().conflictingWith)}</dd>
              <dt>Conflict</dt><dd>{conflictStateText(skill().conflict, skill().conflictingWith)}</dd>
              <dt>Description</dt><dd>{skill().description ?? "No description advertised."}</dd>
            </dl>
            <div class="mg-actions">
              <Show when={controller.scope() !== undefined && remote.state().transport.kind === "open" && !skill().active}>
                <button type="button" class="button button--primary" disabled={controller.activating()} onClick={() => void controller.activate(skill().id)}>Activate in Session</button>
              </Show>
              <Show when={skill().conflict}>
                <button type="button" class="button button--secondary" onClick={() => navigateWorkspace(95)}>Resolve conflict</button>
              </Show>
            </div>
            <Show when={controller.activationStatus()}><p class="mg-note" role="status">{controller.activationStatus()}</p></Show>
          </section>
        )}
      </Show>
      <p class="mg-note">To add, edit or remove installed skills, open Skills on the connected machine. Activate an available skill in an active Session above.</p>
    </div>
  )
}

function pluginKindLabel(kind: PluginKind | undefined): string | undefined {
  if (kind === "builtin") return "Built-in"
  if (kind === "extension") return "Extension"
  return undefined
}

function pluginToolsSummary(tools: readonly string[] | undefined): string {
  if (tools === undefined) return "Tools unreported"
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
        <div class="mg-toolbar__row">
          <button type="button" class="button button--secondary" disabled={!props.target} onClick={refresh}>Refresh</button>
        </div>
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
              <dt>Kind</dt><dd>{pluginKindLabel(item().kind) ?? "Not reported"}</dd>
              <dt>Mode</dt><dd>Read-only (managed on connected machine)</dd>
              <dt>Tools</dt><dd>{item().tools === undefined ? "Not reported" : item().tools!.length > 0 ? item().tools!.join(", ") : "None (0 tools)"}</dd>
            </dl>
          </section>
        )}
      </Show>
      <p class="mg-note">Installed plugins are read-only here; to configure, install or remove installed plugins, open Plugins on the connected machine.</p>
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
      <div class="mg-band">
        <span class="mg-band__kicker">Dots · {view().access}</span>
        <h2 class="mg-band__title">{view().name ?? "Linked assistant"}</h2>
        <span class="mg-band__meta">{view().transport} · {view().configuration}</span>
      </div>
      <div class="mg-actions">
        <button type="button" class="button button--secondary" disabled={!scope() || query().isFetching} onClick={() => void query().refetch({ cancelRefetch: false })}>Refresh status</button>
        <button type="button" class="button button--primary" onClick={(event) => props.dots(event.currentTarget)}>Open Dots connection</button>
      </div>
      <Show when={view().notice}><p class="mg-note" role={query().isError ? "alert" : "status"}>{view().notice}</p></Show>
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
      <section class="mg-stack" aria-label="Dots-origin Sessions">
        <h2>Dots-origin Sessions</h2>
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
      <p class="mg-note">Open Dots on the connected machine to read and reply to threads.</p>
    </div>
  )
}

function BrowserTargetsPage(): JSX.Element {
  const remote = useRemote()
  const summary = createMemo(() => browserTargetSummary(remote.state().interaction, remote.state().transport.kind))
  return (
    <div class="mg-stack" data-management-page="108">
      <div class="mg-band">
        <span class="mg-band__kicker">{summary().state}</span>
        <h2 class="mg-band__title">{summary().label}</h2>
        <span class="mg-band__meta">{summary().detail}</span>
      </div>
      <div class="mg-grid">
        <div class="mg-card">
          <span class="mg-card__head"><Icon name="globe" size={17} /><strong>Paired Chrome tab</strong></span>
          <span class="mg-card__meta">Uses an approved tab in your Chrome extension. Target loss pauses control without auto-reconnecting.</span>
        </div>
        <div class="mg-card">
          <span class="mg-card__head"><Icon name="plus" size={17} /><strong>New tab</strong></span>
          <span class="mg-card__meta">Opens a YCoding-owned tab in the paired browser when requested from Live Control.</span>
        </div>
        <div class="mg-card">
          <span class="mg-card__head"><Icon name="shield" size={17} /><strong>Isolated browser</strong></span>
          <span class="mg-card__meta">Runs with separate browsing data; requires runtime support on the connected machine.</span>
        </div>
      </div>
      <div class="mg-actions">
        <button type="button" class="button button--primary" onClick={() => navigateWorkspace(116)}>Open Live Control</button>
        <button type="button" class="button button--secondary" onClick={() => navigateWorkspace(115)}>Mac setup</button>
      </div>
      <p class="mg-note">Start Live Control in a Session to choose a tab or open a new browser window.</p>
    </div>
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
  return (
    <div class="mg-stack" data-management-page="109">
      <div class="mg-stats">
        <div class="mg-stat"><span class="mg-stat__label">Active</span><span class="mg-stat__value">{counts().active}</span></div>
        <div class="mg-stat"><span class="mg-stat__label">Online</span><span class="mg-stat__value">{counts().online}</span></div>
        <div class="mg-stat"><span class="mg-stat__label">Offline</span><span class="mg-stat__value">{counts().offline}</span></div>
        <div class="mg-stat"><span class="mg-stat__label">Revoked</span><span class="mg-stat__value">{counts().revoked}</span></div>
      </div>
      <div class="mg-toolbar mg-toolbar--stacked">
        <input
          type="search"
          class="mg-search mg-search--full"
          placeholder="Search devices"
          aria-label="Search devices"
          value={props.navigation.state.machineQuery}
          onInput={(event) => props.navigation.set("machineQuery", event.currentTarget.value)}
        />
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
            <button type="button" class="button button--secondary" onClick={() => navigateWorkspace(67)}>
              Pair a device
            </button>
            <button type="button" class="button button--secondary" onClick={(event) => openMachineSettings(event.currentTarget)}>
              Machine settings
            </button>
          </div>
        </div>
      </div>
      <MachineSettings
        phoneLayout={props.phoneLayout}
        compact
        filterQuery={props.navigation.state.machineQuery}
        statusFilter={props.navigation.state.machineFilter}
        showRefresh={false}
      />
      <DeviceSettings showRefresh={false} />
    </div>
  )
}

function RuntimeDiagnosticsPage(): JSX.Element {
  const remote = useRemote()
  const reachable = () => remote.state().activeDeviceID !== undefined && remote.state().transport.kind === "open" && remote.state().connection.kind === "connected"
  const monitoring = createRemoteQuery(remote.store.queryClient, () => remote.queries.monitoring(remote.scope(), reachable()))
  const monitor = () => usageRead(monitoring())
  const incidents = createRemoteQuery(remote.store.queryClient, () => remote.queries.incidentReport(remote.scope(), reachable(), { group: "model", limit: 10 }))
  const incidentData = () => usageRead(incidents())
  const [snapshot, setSnapshot] = createSignal(remote.store.latency.snapshot())
  const [nowMs, setNowMs] = createSignal(Date.now())
  onMount(() => {
    const unsubscribe = remote.store.latency.subscribe(() => {
      setSnapshot(remote.store.latency.snapshot())
      setNowMs(Date.now())
    })
    const timer = window.setInterval(() => setNowMs(Date.now()), 5_000)
    onCleanup(() => {
      unsubscribe()
      window.clearInterval(timer)
    })
  })
  const latest = () => snapshot().samples.at(-1)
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
  const drop = () => remote.state().lastRelayDrop
  return (
    <div class="mg-stack" data-management-page="110">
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
          <h2>Machine monitoring (3058 monitoring.get)</h2>
          <button type="button" class="button button--secondary button--small" disabled={!reachable() || monitoring().fetchStatus === "fetching"} onClick={() => void monitoring().refetch()}>Refresh monitoring</button>
        </div>
        <Show when={reachable() && monitor().data} fallback={<p class="mg-empty" role="status">{!reachable() ? "Reconnect to read machine monitoring." : monitor().status === "unsupported" ? "Monitoring is unsupported on this machine." : monitor().status === "error" ? monitor().message : "Loading monitoring…"}</p>}>
          {(data) => (
            <dl>
              <dt>Live state</dt><dd>{data().live.state}</dd>
              <dt>Observed</dt><dd>{new Date(data().live.observedAtMs).toLocaleString()}</dd>
              <Show when={data().tasks}>{(tasks) => <><dt>Managed tasks</dt><dd>{tasks().availability}{tasks().nonterminal !== undefined ? ` · ${tasks().nonterminal} nonterminal` : ""}</dd></>}</Show>
              <Show when={data().provider}>{(provider) => <><dt>Provider P95</dt><dd>{provider().totalP95Ms !== undefined ? `${provider().totalP95Ms} ms` : "No timing sample"}</dd></>}</Show>
              <dt>Historical rows</dt><dd>{data().historical.rows.length} rows · {data().historical.incidents.length} incident groups</dd>
            </dl>
          )}
        </Show>
      </section>
      <section class="mg-detail" aria-label="Model incident summary">
        <div class="mg-toolbar">
          <h2>Model incidents (2064 incident.report)</h2>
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
    </div>
  )
}

function UpdatesPage(): JSX.Element {
  return (
    <div class="mg-stack" data-management-page="111">
      <div class="mg-band">
        <span class="mg-band__kicker">Web client</span>
        <h2 class="mg-band__title">{pwaInstall.isInstalled() ? "Installed app" : "Browser"}</h2>
        <span class="mg-band__meta">For Desktop updates and installation progress, open Updates on the connected machine.</span>
      </div>
      <AppSettings />
    </div>
  )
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
      <Match when={props.pageID === 111}><UpdatesPage /></Match>
    </Switch>
  )
}
