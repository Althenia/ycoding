import { describe, expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { catalogKey, type CatalogTarget, type CatalogView } from "../catalog"
import { RemoteProvider } from "../context"
import { createRemoteHttp } from "../http"
import type { ProviderAuthState } from "../provider-auth"
import type { QueryScope } from "../queries"
import { createRemoteStore } from "../store"
import type { RemoteRequestOutcome, RemoteTransportStatus } from "../transport"
import type { RemoteConnectionState } from "../view-model"
import { createAppUpdate } from "../../pwa/update"
import { deviceLine, providerLine, skillLine, workloadRows } from "./management-pages-model"
import { remoteKeys } from "../queries"
import { createManagementNavigation, createReadOnlyProviderAuthController, formatCpuPercent, formatMemoryBytes, ManagementPage, roundTripSeries } from "./management-pages"

const target: CatalogTarget = { workspaceID: "ws_mgmt_test" }
const longSkillDescription = "Very long multiline skill description that must live in the selected detail panel instead of pushing the list fold down."
const longPluginDetail = "Verbose plugin command detail text that must appear in the selected detail panel rather than expanding every row."

const readyCatalog: CatalogView = {
  status: "ready",
  agents: [{ id: "build", name: "Build", mode: "primary", hidden: false, description: "Must not substitute for plugins" }],
  models: [],
  commands: [
    { name: "init", description: longPluginDetail },
    { name: "review", description: "Secondary command detail text" },
  ],
  skills: [
    { id: "sk_alpha", name: "Alpha skill", slash: true, source: "project", scope: "project", autoinvoke: true, description: longSkillDescription },
    { id: "sk_beta", name: "Beta skill", slash: false, source: "builtin", autoinvoke: false, description: "Secondary skill description" },
  ],
  plugins: [
    { id: "core-fs", kind: "builtin", tools: ["read_file", "search_glob"] },
    { id: "team-lint", kind: "extension", tools: ["lint_workspace"] },
  ],
  references: [],
  resources: [],
}

function renderManagementPage(
  pageID: 101 | 102 | 105 | 106 | 109 | 110 | 111,
  configure?: (navigation: ReturnType<typeof createManagementNavigation>) => void,
  catalogOverride: CatalogView = readyCatalog,
  targetOverride: CatalogTarget | undefined = target,
  appUpdateOverride?: ReturnType<typeof createAppUpdate>,
  setupStore?: (store: ReturnType<typeof createRemoteStore>) => void,
): string {
  const previousWindow = Object.getOwnPropertyDescriptor(globalThis, "window")
  Object.defineProperty(globalThis, "window", { configurable: true, value: { location: { search: "" } } })
  const store = createRemoteStore({
    http: createRemoteHttp(),
    createTransport: () => {
      throw new Error("Rendering must not connect")
    },
  })
  const navigation = createManagementNavigation()
  configure?.(navigation)
  try {
    store.container.setState((current) => ({
      ...current,
      owner: { id: "owner_mgmt_test", expiresAt: Date.now() + 60_000 },
      activeDeviceID: "dev_alpha",
      connection: { kind: "connected", deviceName: "Build Box" },
      devices: [
        { id: "dev_alpha", name: "macbook-alpha", alias: "Build Box", status: "active", online: true, createdAt: 1_680_000_000_000, lastSeenAt: 1_700_000_000_000 },
        { id: "dev_beta", name: "studio-beta", status: "active", online: false, createdAt: 1_680_000_000_000, lastSeenAt: 1_700_000_000_000 },
        { id: "dev_gamma", name: "old-laptop", status: "revoked", online: false, createdAt: 1_680_000_000_000, lastSeenAt: 1_690_000_000_000 },
      ],
      catalogs: targetOverride ? { ...current.catalogs, [catalogKey(targetOverride)]: catalogOverride } : current.catalogs,
    }))
    setupStore?.(store)
    return renderToString(() => (
      <RemoteProvider createStore={() => ({ ...store, load: async () => {} })}>
        <ManagementPage
          navigation={navigation}
          pageID={pageID}
          phoneLayout={false}
          target={targetOverride}
          update={appUpdateOverride}
          connect={() => {}}
          dots={() => {}}
          onOpenPage={() => {}}
        />
      </RemoteProvider>
    ))
  } finally {
    if (previousWindow) Object.defineProperty(globalThis, "window", previousWindow)
    else delete (globalThis as { window?: unknown }).window
  }
}

describe("management pages layout (#101/#105/#106/#109)", () => {
  test("system overview renders its text over the scene and compact Manage list without stats grid or status footer", () => {
    const html = renderManagementPage(101)
    expect(html).toContain('data-management-page="101"')
    expect(html).toContain("mg-band focus-scenery")
    expect(html).not.toContain("mg-stats")
    expect(html).not.toContain("mg-grid")
    expect(html).not.toContain("mg-split")
    expect(html).not.toContain("mg-footer")
    expect(html).not.toContain("<footer")
    expect(html).toContain('aria-label="Management tools"')
    expect(html).toContain("mg-row__icon")
    expect(html).toContain("mg-row__chevron")
    expect(html).toContain("loaded Sessions")
    expect(html).toContain("online of")
    expect(html).toContain("unhandled")
  })

  test("skills page renders full-width search, unboxed rows, a v3 card and its full metadata under More", () => {
    const html = renderManagementPage(105)
    expect(html).toContain('data-management-page="105"')
    expect(html).not.toContain("mg-split")
    expect(html).not.toContain("mg-footer")
    expect(html).not.toContain("<footer")
    expect(html).toContain("mg-toolbar--stacked")
    expect(html).toContain("mg-search--full")
    expect(html).not.toContain("mg-list--roomy")
    expect(html).toContain("mg-row__glyph")
    expect(html).toContain("mg-row__check")
    expect(html).toContain("mg-row__chevron")
    expect(html).toContain('aria-pressed="true"')
    expect(html).toContain(">Active<")
    expect(html).toContain(">Conflicts<")
    expect(html).not.toContain("Active (0)")
    expect(html).not.toContain("Conflicts (0)")
    const listStart = html.indexOf('aria-label="Installed skills"')
    const detailStart = html.indexOf('aria-label="Selected skill details"')
    expect(listStart).toBeGreaterThan(-1)
    expect(detailStart).toBeGreaterThan(listStart)
    const listMarkup = html.slice(listStart, detailStart)
    const detailMarkup = html.slice(detailStart)
    expect(listMarkup).toContain("Alpha skill")
    expect(listMarkup).toContain("Auto · Project")
    expect(listMarkup).toContain("Manual · Built-in")
    expect(listMarkup).not.toContain(longSkillDescription)
    expect(detailMarkup).toContain(longSkillDescription)
    expect(detailMarkup).toContain("Project")
    expect(detailMarkup).toContain("Auto-invoke")
    expect(detailMarkup).toContain("No active Session")
    const card = detailMarkup.slice(0, detailMarkup.indexOf("<summary"))
    expect(card).toContain("Source · Project · Project scope")
    expect(card).toContain("Enabled for this project")
    expect(card).toContain("Status not reported")
    expect(card).toContain("Active in this Session")
    expect(card).not.toContain("<dt>")
    expect(card).not.toContain('role="switch"')
    expect(card).not.toContain("Skill conflict")
    expect(html).toContain("installed skills")
    expect(html).toContain("connected machine")

    const emptySkills = renderManagementPage(105, undefined, { ...readyCatalog, skills: [] })
    expect(emptySkills).toContain("installed skills")
    expect(emptySkills).toContain("connected machine")
    expect(emptySkills).not.toContain("<footer")

    const noTargetSkills = renderManagementPage(105, undefined, readyCatalog, undefined)
    expect(noTargetSkills).toContain("installed skills")
    expect(noTargetSkills).toContain("connected machine")
    expect(noTargetSkills).not.toContain("<footer")
  })

  test("provider registry opens on the v3 card with the field table under More and a long list capped", () => {
    const models = ["anthropic", "cerebras", "deepseek", "google", "groq", "mistral", "openai", "xai"].map((providerID) => ({ providerID, id: `${providerID}-model`, name: `${providerID} model`, variants: [] }))
    const html = renderManagementPage(102, undefined, { ...readyCatalog, models })
    const card = html.slice(html.indexOf('aria-label="Selected provider details"'), html.indexOf("<summary", html.indexOf('aria-label="Selected provider details"')))
    expect(card).toContain("Not connected")
    expect(card).toContain(">Manage accounts<")
    expect(card).toContain(">Choose model<")
    expect(card).toContain('role="switch"')
    expect(card).toContain('aria-checked="false"')
    expect(card).toContain("Add provider")
    expect(card).not.toContain("<dt>")
    expect(html).toContain("<dt>Provider ID</dt>")
    expect(html.split('class="mg-row mg-row--pick"').length - 1).toBe(7)
    expect(html).toContain("Show all 8 providers")
  })

  test("rows name what the machine reported and nothing else", () => {
    const provider = { id: "openai", name: "OpenAI", connected: true, modelCount: 3, profileCount: 1, methods: ["API key"] }
    const profile = (status: "connected" | "expired") => ({ id: "openai", name: "OpenAI", providers: ["openai"], methods: [], profiles: [{ name: "Personal", active: true, kind: "oauth" as const, status }] })
    expect(providerLine({ ...provider, integration: profile("connected") })).toBe("Personal · 3 models")
    expect(providerLine({ ...provider, connected: false, integration: profile("expired") })).toBe("Sign-in expired · Personal")
    expect(providerLine({ ...provider, modelCount: 0 })).toBe("Connected · models not reported")
    expect(providerLine({ ...provider, connected: false, methods: [] })).toBe("Not connected")
    const skill = { id: "sk", name: "Skill", slash: false, active: false, conflict: false, conflictingWith: [] }
    expect(skillLine(skill)).toBe("Skill · source not reported")
    expect(skillLine({ ...skill, conflict: true, conflictingWith: ["release"], source: "project" as const })).toBe("Conflict · release")
    const device = { id: "d", name: "studio", status: "active" as const, online: false, createdAt: 0 }
    expect(deviceLine(device, undefined)).toBe("Offline · never seen")
    expect(deviceLine({ ...device, online: true }, "d")).toBe("Selected machine · Online")
    expect(deviceLine({ ...device, status: "revoked" as const }, undefined)).toBe("Revoked")
  })

  test("machine manager opens on the device list and its v3 card, with monitoring under More", () => {
    const html = renderManagementPage(109)
    const shown = html.slice(0, html.indexOf("<details"))
    expect(shown).toContain("Selected machine · Online")
    expect(shown).toContain("Offline · last seen")
    expect(shown).toContain("platform not reported")
    expect(shown).toContain(">Pair a device<")
    expect(shown).toContain(">Machine settings<")
    expect(shown).toContain("Paired device")
    expect(shown).toContain('aria-checked="true"')
    expect(shown).toContain(">Rename device<")
    expect(shown).not.toContain(">Connect<")
    expect(shown).not.toContain("Machine monitoring")
    expect(html.slice(html.indexOf("<details"))).toContain("Machine monitoring")

    const other = renderManagementPage(109, (navigation) => navigation.set("machine", "dev_beta"))
    const card = other.slice(other.indexOf('aria-label="Selected device"'), other.indexOf("<details"))
    expect(card).toContain("studio-beta")
    expect(card).not.toContain("Selected machine")
    expect(card).not.toContain(">Connect<")
  })

  test("plugins page renders real installed plugin inventory and read-only details without substituting commands or agents", () => {
    const html = renderManagementPage(106)
    expect(html).toContain('data-management-page="106"')
    expect(html).not.toContain("mg-split")
    expect(html).not.toContain("mg-footer")
    expect(html).not.toContain("<footer")
    expect(html).toContain("mg-toolbar--stacked")
    expect(html).toContain("mg-search--full")
    expect(html).toContain("mg-list--roomy")
    expect(html).toContain("mg-row__icon")
    expect(html).toContain("mg-row__check")
    expect(html).toContain("mg-row__chevron")
    expect(html).toContain('aria-pressed="true"')
    const listStart = html.indexOf('aria-label="Installed plugins"')
    const detailStart = html.indexOf('aria-label="Selected plugin details"')
    expect(listStart).toBeGreaterThan(-1)
    expect(detailStart).toBeGreaterThan(listStart)
    const listMarkup = html.slice(listStart, detailStart)
    const detailMarkup = html.slice(detailStart)
    expect(listMarkup).toContain("core-fs")
    expect(listMarkup).toContain("team-lint")
    expect(listMarkup).toContain("Built-in")
    expect(listMarkup).toContain("Extension")
    expect(listMarkup).not.toContain("init")
    expect(listMarkup).not.toContain("Build")
    expect(listMarkup).not.toContain(longPluginDetail)
    expect(detailMarkup).toContain("read_file")
    expect(detailMarkup).toContain("search_glob")
    expect(detailMarkup).toContain("Read-only (managed on connected machine)")
    expect(detailMarkup.slice(0, detailMarkup.indexOf("</section>"))).not.toContain("<button")

    const unadvertised = renderManagementPage(106, undefined, { ...readyCatalog, plugins: undefined })
    expect(unadvertised).toContain("did not advertise a plugin inventory")
    expect(unadvertised).toContain("installed plugins")
    expect(unadvertised).toContain("read-only")
    expect(unadvertised).toContain("connected machine")
    expect(unadvertised).not.toContain("<footer")
    expect(unadvertised).not.toContain("init")
    expect(unadvertised).not.toContain("Build")

    const emptyPlugins = renderManagementPage(106, undefined, { ...readyCatalog, plugins: [] })
    expect(emptyPlugins).toContain("No plugins are installed.")
    expect(emptyPlugins).toContain("installed plugins")
    expect(emptyPlugins).toContain("read-only")
    expect(emptyPlugins).toContain("connected machine")
    expect(emptyPlugins).not.toContain("<footer")

    const noTargetPlugins = renderManagementPage(106, undefined, readyCatalog, undefined)
    expect(noTargetPlugins).toContain("installed plugins")
    expect(noTargetPlugins).toContain("read-only")
    expect(noTargetPlugins).toContain("connected machine")
    expect(noTargetPlugins).not.toContain("<footer")

    const idOnlyHtml = renderManagementPage(106, undefined, {
      ...readyCatalog,
      plugins: [{ id: "id-only-plugin" }, { id: "zero-tools-plugin", tools: [] }],
    })
    expect(idOnlyHtml).toContain("id-only-plugin")
    expect(idOnlyHtml).toContain("Tools not advertised")
    expect(idOnlyHtml).toContain("zero-tools-plugin")
    expect(idOnlyHtml).toContain("No tools")
    expect(idOnlyHtml).not.toContain("Built-in")
    expect(idOnlyHtml).not.toContain("Extension")
    const idOnlyDetail = idOnlyHtml.slice(idOnlyHtml.indexOf('aria-label="Selected plugin details"'))
    expect(idOnlyDetail).toContain("<dt>Kind</dt><dd>Not advertised</dd>")
    expect(idOnlyDetail).toContain("<dt>Tools</dt><dd>Tools not advertised</dd>")

    const emptyToolsHtml = renderManagementPage(
      106,
      (nav) => { nav.set("plugin", "zero-tools-plugin") },
      { ...readyCatalog, plugins: [{ id: "id-only-plugin" }, { id: "zero-tools-plugin", tools: [] }] },
    )
    const emptyToolsDetail = emptyToolsHtml.slice(emptyToolsHtml.indexOf('aria-label="Selected plugin details"'))
    expect(emptyToolsDetail).toContain("<dt>Kind</dt><dd>Not advertised</dd>")
    expect(emptyToolsDetail).toContain("<dt>Tools</dt><dd>None (0 tools)</dd>")
  })

  test("management-console.css scopes 375px first-fold rules for #105/#106 without touching other routes", async () => {
    const css = await Bun.file(new URL("./management-console.css", import.meta.url)).text()
    expect(css).toContain('.app--settings:has([data-management-page="105"], [data-management-page="106"]) .status-footer--standalone')
    expect(css).toContain(':is([data-management-page="105"], [data-management-page="106"]) .mg-row--roomy')
  })

  test("management-console.css gives non-roomy row copy full width before wrapping meta on narrow screens (#102)", async () => {
    const css = await Bun.file(new URL("./management-console.css", import.meta.url)).text()
    expect(css).toContain(".mg-row:not(.mg-row--roomy) > .mg-row__copy")
    expect(css).toContain(".mg-row:not(.mg-row--roomy) > .mg-row__meta")
  })

  test("runtime diagnostics (#110) uses plain titles, leads with round-trip chart and empty state, and renders memory/CPU or unreported", () => {
    expect(formatMemoryBytes(undefined)).toBe("Memory not reported")
    expect(formatMemoryBytes(0)).toBe("0 B")
    expect(formatMemoryBytes(402_653_184)).toBe("384.0 MiB")
    expect(formatCpuPercent(undefined)).toBe("CPU not reported")
    expect(formatCpuPercent(0)).toBe("0.0%")
    expect(formatCpuPercent(6.8)).toBe("6.8%")

    const now = 1_700_000_060_000
    expect(roundTripSeries([], now)).toEqual({ points: [], latestMs: undefined, maxMs: 0 })
    const oldSample = { kind: "request" as const, at: new Date(now - 61_000).toISOString(), operation: "session.list" as const, outcome: "ok" as const, queueMs: 1, totalMs: 99 }
    const longTask = { kind: "long-task" as const, at: new Date(now - 10_000).toISOString(), durationMs: 55 }
    expect(roundTripSeries([oldSample, longTask], now)).toEqual({ points: [], latestMs: undefined, maxMs: 0 })

    const s1 = { kind: "request" as const, at: new Date(now - 30_000).toISOString(), operation: "session.list" as const, outcome: "ok" as const, queueMs: 1, totalMs: 40 }
    const s2 = { kind: "request" as const, at: new Date(now - 10_000).toISOString(), operation: "session.get" as const, outcome: "ok" as const, queueMs: 2, totalMs: 80 }
    const series = roundTripSeries([s1, s2], now)
    expect(series.latestMs).toBe(80)
    expect(series.points).toHaveLength(2)
    expect(series.points[0]!.x).toBe(50)
    expect(series.points[1]!.x).toBeGreaterThan(series.points[0]!.x)

    const emptyHtml = renderManagementPage(110)
    expect(emptyHtml).toContain('data-management-page="110"')
    expect(emptyHtml).toContain("<h2>Machine monitoring</h2>")
    expect(emptyHtml).toContain("<h2>Model incidents</h2>")
    expect(emptyHtml).not.toContain("3058 monitoring.get")
    expect(emptyHtml).not.toContain("2064 incident.report")
    expect(emptyHtml).toContain("No round-trip samples in the last 60 seconds.")
    expect(emptyHtml).not.toContain("<polyline")

    const withMetricsHtml = renderManagementPage(110, undefined, readyCatalog, target, undefined, (store) => {
      store.container.setState((current) => ({ ...current, transport: { kind: "open" } }))
      const scope = { deviceID: "dev_alpha", generation: 0 }
      store.queryClient.setQueryData(remoteKeys.monitoring(scope), {
        status: "ready",
        data: {
          scope: "machine",
          live: { state: "healthy", observedAtMs: now, rssBytes: 402_653_184, cpuPct: 6.8 },
          historical: { availability: "fresh", rows: [], incidents: [], regressions: [] },
        },
      })
    })
    expect(withMetricsHtml).toContain("<dt>Memory</dt><dd>384.0 MiB</dd>")
    expect(withMetricsHtml).toContain("<dt>CPU</dt><dd>6.8%</dd>")

    const unreportedHtml = renderManagementPage(110, undefined, readyCatalog, target, undefined, (store) => {
      store.container.setState((current) => ({ ...current, transport: { kind: "open" } }))
      const scope = { deviceID: "dev_alpha", generation: 0 }
      store.queryClient.setQueryData(remoteKeys.monitoring(scope), {
        status: "ready",
        data: {
          scope: "machine",
          live: { state: "healthy", observedAtMs: now },
          historical: { availability: "fresh", rows: [], incidents: [], regressions: [] },
        },
      })
    })
    expect(unreportedHtml).toContain("<dt>Memory</dt><dd>Memory not reported</dd>")
    expect(unreportedHtml).toContain("<dt>CPU</dt><dd>CPU not reported</dd>")
    expect(emptyHtml).toContain("<dt>Active workload</dt><dd>not read yet</dd>")
    expect(emptyHtml).toContain("<dt>Monitoring reading</dt><dd>not reported</dd>")
  })

  test("machine manager renders KPIs, full-width device search, status filter, refresh, pair, settings, and compact rows", () => {
    const html = renderManagementPage(109)
    expect(html).toContain('data-management-page="109"')
    expect(html).toContain("mg-stats")
    expect(html).toContain('aria-label="Search devices"')
    expect(html).toContain("mg-search--full")
    expect(html).toContain('aria-label="Filter devices"')
    expect(html).toContain(">Refresh<")
    expect(html).toContain(">Pair a device<")
    expect(html).toContain(">Machine settings<")
    expect(html).toContain("Build Box")
    expect(html).toContain("studio-beta")
    expect(html).toContain('aria-label="Edit name of Build Box"')
    expect(html).toContain("Keep-awake safety details")
    expect(html).toContain('aria-expanded="false"')
  })

  test("machine manager filters devices by query and status", () => {
    const html = renderManagementPage(109, (navigation) => {
      navigation.set("machineQuery", "studio")
      navigation.set("machineFilter", "offline")
    })
    expect(html).toContain("studio-beta")
    expect(html).not.toContain('data-device-id="dev_alpha"')
    expect(html).not.toContain('data-device-id="dev_gamma"')
  })

  test("updates page (#111) shows real update lifecycle, dismissed pending retry, unsent guard, and no Later while applying", () => {
    const idle = createAppUpdate()
    const idleHtml = renderManagementPage(111, undefined, readyCatalog, target, idle)
    expect(idleHtml).toContain('data-management-page="111"')
    expect(idleHtml).toContain("Web client update")
    expect(idleHtml).toContain("No update waiting")
    expect(idleHtml).toContain("happen on the machine")
    expect(idleHtml).not.toContain("remote Web protocol")
    expect(idleHtml).not.toContain("Up to date")
    expect(idleHtml).not.toContain("Rollback")
    expect(idleHtml).not.toContain("Later")

    let unsaved = false
    const ready = createAppUpdate()
    const worker = { state: "installed", postMessage: () => {}, addEventListener: () => {} }
    ready.start(
      { waiting: worker, update: async () => {}, addEventListener: () => {} },
      {
        container: { controller: {}, addEventListener: () => {} },
        reload: () => {},
        every: () => () => {},
        onResume: () => () => {},
        unsaved: () => unsaved,
        now: () => 0,
      },
    )
    const readyHtml = renderManagementPage(111, undefined, readyCatalog, target, ready)
    expect(readyHtml).toContain("Update ready")
    expect(readyHtml).toContain(">Later<")
    expect(readyHtml).toContain(">Update<")

    ready.dismiss()
    const dismissedHtml = renderManagementPage(111, undefined, readyCatalog, target, ready)
    expect(ready.available()).toBe(false)
    expect(ready.pending()).toBe(true)
    expect(dismissedHtml).toContain("Update waiting")
    expect(dismissedHtml).not.toContain("No update waiting")
    expect(dismissedHtml).not.toContain("No newer Web client build is waiting")
    expect(dismissedHtml).not.toContain(">Later<")
    expect(dismissedHtml).toContain(">Update<")

    unsaved = true
    ready.apply()
    const blockedHtml = renderManagementPage(111, undefined, readyCatalog, target, ready)
    expect(blockedHtml).toContain("Waiting on unsent work")
    expect(blockedHtml).toContain("Send or clear your unsent work, then update.")
    expect(blockedHtml).toContain(">Update<")

    unsaved = false
    ready.apply()
    const applyingHtml = renderManagementPage(111, undefined, readyCatalog, target, ready)
    expect(applyingHtml).toContain("Updating…")
    expect(applyingHtml).not.toContain(">Later<")
    expect(applyingHtml).toContain("disabled")
  })
})

describe("provider registry read-only load controller (#102)", () => {
  const providerList = (name: string) => ({
    status: "ok" as const,
    value: {
      data: [{
        id: "llama",
        name,
        providers: ["llama"],
        profiles: [{ name: "default", active: true, kind: "key", status: "connected" }],
        methods: [{ type: "key", label: "API key", available: true }],
      }],
    },
  })

  const createStateObserver = () => {
    let latest: ProviderAuthState = { phase: "loading", integrations: [] }
    const waiters: { readonly match: (state: ProviderAuthState) => boolean; readonly resolve: (state: ProviderAuthState) => void }[] = []
    const changed = (next: ProviderAuthState) => {
      latest = next
      for (let index = waiters.length - 1; index >= 0; index -= 1) {
        const waiter = waiters[index]!
        if (waiter.match(next)) {
          waiters.splice(index, 1)
          waiter.resolve(next)
        }
      }
    }
    const waitFor = (match: (state: ProviderAuthState) => boolean): Promise<ProviderAuthState> =>
      match(latest) ? Promise.resolve(latest) : new Promise((resolve) => waiters.push({ match, resolve }))
    return { latest: () => latest, changed, waitFor }
  }

  const createDeferredReply = () => {
    let settle!: (value: RemoteRequestOutcome) => void
    const promise = new Promise<RemoteRequestOutcome>((resolve) => { settle = resolve })
    return {
      promise,
      deliver: async (value: RemoteRequestOutcome) => {
        settle(value)
        await promise
        await new Promise<void>((resolve) => queueMicrotask(resolve))
      },
    }
  }

  test("waits for open connected state before issuing provider.auth.list and reports offline without firing", async () => {
    let scope: QueryScope | undefined = { deviceID: "dev_alpha", generation: 1 }
    let transportKind: RemoteTransportStatus["kind"] = "connecting"
    let connectionKind: RemoteConnectionState["kind"] = "connecting"
    let currentTarget: CatalogTarget | undefined = undefined
    const calls: { readonly operation: string; readonly input: Readonly<Record<string, unknown>> }[] = []
    const observer = createStateObserver()
    const controller = createReadOnlyProviderAuthController({
      scope: () => scope,
      connectionKind: () => connectionKind,
      transportKind: () => transportKind,
      target: () => currentTarget,
      request: async (_owner, operation, input) => {
        calls.push({ operation, input })
        return providerList("Local llama-server")
      },
      changed: observer.changed,
    })

    controller.sync()
    expect(observer.latest().phase).toBe("loading")
    expect(observer.latest().message).toBeUndefined()
    expect(calls).toEqual([])

    currentTarget = target
    transportKind = "open"
    controller.sync()
    expect(observer.latest().phase).toBe("loading")
    expect(observer.latest().message).toBeUndefined()
    expect(calls).toEqual([])

    connectionKind = "offline"
    controller.sync()
    expect(observer.latest().phase).toBe("failed")
    expect(observer.latest().message).toBe("Reconnect to the machine to load providers.")
    expect(calls).toEqual([])

    connectionKind = "connected"
    controller.sync()
    const ready = await observer.waitFor((state) => state.phase === "ready")
    expect(calls).toEqual([{ operation: "provider.auth.list", input: { target: { workspace: "ws_mgmt_test" } } }])
    expect(ready.integrations[0]?.name).toBe("Local llama-server")

    currentTarget = undefined
    controller.sync()
    expect(observer.latest().phase).toBe("failed")
    expect(observer.latest().message).toBe("Select a workspace or Session to inspect provider integrations.")

    scope = undefined
    controller.dispose()
  })

  test("fences stale provider.auth.list replies across reload and disconnect", async () => {
    const scope: QueryScope = { deviceID: "dev_alpha", generation: 1 }
    let transportKind: RemoteTransportStatus["kind"] = "open"
    let connectionKind: RemoteConnectionState["kind"] = "connected"
    const replies: ReturnType<typeof createDeferredReply>[] = []
    const observer = createStateObserver()
    const controller = createReadOnlyProviderAuthController({
      scope: () => scope,
      connectionKind: () => connectionKind,
      transportKind: () => transportKind,
      target: () => target,
      request: () => {
        const reply = createDeferredReply()
        replies.push(reply)
        return reply.promise
      },
      changed: observer.changed,
    })

    controller.sync()
    controller.reload()
    expect(replies).toHaveLength(2)

    const freshReady = observer.waitFor((state) => state.phase === "ready")
    await replies[1]!.deliver(providerList("Fresh provider"))
    expect((await freshReady).integrations[0]?.name).toBe("Fresh provider")

    await replies[0]!.deliver({ status: "unavailable", reason: "in-flight-limit" })
    expect(observer.latest().phase).toBe("ready")
    expect(observer.latest().message).toBeUndefined()
    expect(observer.latest().integrations[0]?.name).toBe("Fresh provider")

    controller.reload()
    expect(replies).toHaveLength(3)
    connectionKind = "offline"
    transportKind = "closed"
    controller.sync()
    expect(observer.latest().phase).toBe("failed")
    expect(observer.latest().message).toBe("Reconnect to the machine to load providers.")

    await replies[2]!.deliver(providerList("Late after disconnect"))
    expect(observer.latest().phase).toBe("failed")
    expect(observer.latest().message).toBe("Reconnect to the machine to load providers.")

    controller.dispose()
  })

  test("same owner/key with repeated unrelated changes while loading and after response causes only one read; reload and target change load fresh", async () => {
    let scope: QueryScope = { deviceID: "dev_alpha", generation: 1 }
    let currentTarget: CatalogTarget = { workspaceID: "wsp_work" }
    const requests: Readonly<Record<string, unknown>>[] = []
    const replies: ReturnType<typeof createDeferredReply>[] = []
    const observer = createStateObserver()
    const controller = createReadOnlyProviderAuthController({
      scope: () => scope,
      connectionKind: () => "connected",
      transportKind: () => "open",
      target: () => currentTarget,
      request: (_owner, _operation, input) => {
        requests.push(input)
        const reply = createDeferredReply()
        replies.push(reply)
        return reply.promise
      },
      changed: observer.changed,
    })

    controller.sync()
    expect(replies).toHaveLength(1)
    expect(requests[0]).toEqual({ target: { workspace: "wsp_work" } })
    expect(observer.latest().phase).toBe("loading")

    for (let index = 0; index < 3; index += 1) {
      scope = { deviceID: "dev_alpha", generation: 1 }
      currentTarget = { workspaceID: "wsp_work" }
      controller.sync()
    }
    expect(replies).toHaveLength(1)
    expect(observer.latest().phase).toBe("loading")

    const initialReady = observer.waitFor((state) => state.phase === "ready")
    await replies[0]!.deliver(providerList("Workspace provider"))
    expect((await initialReady).integrations[0]?.name).toBe("Workspace provider")

    for (let index = 0; index < 3; index += 1) {
      scope = { deviceID: "dev_alpha", generation: 1 }
      currentTarget = { workspaceID: "wsp_work" }
      controller.sync()
    }
    expect(replies).toHaveLength(1)
    expect(observer.latest().phase).toBe("ready")
    expect(observer.latest().integrations[0]?.name).toBe("Workspace provider")

    controller.reload()
    expect(replies).toHaveLength(2)
    expect(requests[1]).toEqual({ target: { workspace: "wsp_work" } })
    const reloadedReady = observer.waitFor((state) => state.phase === "ready" && state.integrations[0]?.name === "Reloaded provider")
    await replies[1]!.deliver(providerList("Reloaded provider"))
    expect((await reloadedReady).integrations[0]?.name).toBe("Reloaded provider")

    currentTarget = { sessionID: "ses_live" }
    controller.sync()
    expect(replies).toHaveLength(3)
    expect(requests[2]).toEqual({ target: { sessionID: "ses_live" } })
    const sessionReady = observer.waitFor((state) => state.phase === "ready" && state.integrations[0]?.name === "Session provider")
    await replies[2]!.deliver(providerList("Session provider"))
    expect((await sessionReady).integrations[0]?.name).toBe("Session provider")

    controller.dispose()
  })
})

test("a running Session without its own model reads the default it uses, and says when that is loading or failed", () => {
  const sessions = ["own", "default", "pending", "broken"].map((id) => ({ id, title: id, ...(id === "own" ? { model: { providerID: "openai", id: "gpt" } } : {}) }))
  const reading = { at: 1_000, running: sessions.map((session) => session.id), waiting: 0,
    defaults: { default: { agents: [], defaultModel: { providerID: "anthropic", id: "sonnet" } }, broken: "failed" as const } }
  expect(workloadRows({ reading, sessions, connected: true, now: 1_000 }).routing.slice(0, 4).map((row) => row.value)).toEqual([
    "openai/gpt", "anthropic/sonnet · default", "loading default model", "default model failed to load",
  ])
})

test("diagnostics workload names up to six running routes without account data and marks old or disconnected readings stale", () => {
  const sessions = Array.from({ length: 7 }, (_, index) => ({ id: `ses_${index}`, title: `Run ${index}`,
    model: { providerID: "openai", id: "gpt", variant: "high", profile: "work" } }))
  const reading = { at: 1_000, running: sessions.map((session) => session.id), waiting: 2, open: { subagents: 3 } }
  const fresh = workloadRows({ reading, sessions, connected: true, now: 16_000 })
  expect(fresh.workload).toEqual([
    { label: "Active workload", value: "7 running · 2 waiting", note: `read ${new Date(1_000).toLocaleString()}` },
    { label: "This Session", value: "not reported shells running · 3 subagents", note: `read ${new Date(1_000).toLocaleString()}` },
  ])
  expect(fresh.routing.map((row) => row.label)).toEqual(["Run 0", "Run 1", "Run 2", "Run 3", "Run 4", "Run 5", "1 more running Sessions", "This browser"])
  expect(fresh.routing[0]!.value).toBe("openai/gpt · high · work")
  expect(workloadRows({ reading, sessions, connected: true, now: 16_001 }).workload[0]!.note).toEndWith("stale")
  const counted = (shellsPartial: boolean) => workloadRows({ reading: { ...reading, open: { shells: 50, shellsPartial, subagents: 3 } }, sessions, connected: true, now: 1_000 }).workload[1]!.value
  expect([counted(false), counted(true)]).toEqual(["50 shells running · 3 subagents", "50+ shells running · 3 subagents"])
  const offline = workloadRows({ reading, sessions: [], connected: false, now: 1_000 })
  expect(offline.workload[0]!.note).toEndWith("stale")
  expect(offline.routing[0]).toEqual({ label: "ses_0", value: "loading model" })
  expect(offline.routing.at(-1)).toEqual({ label: "This browser", value: "reconnecting" })
})
