import { describe, expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { catalogKey, type CatalogTarget, type CatalogView } from "../catalog"
import { RemoteProvider } from "../context"
import { createRemoteHttp } from "../http"
import { createRemoteStore } from "../store"
import { createManagementNavigation, ManagementPage } from "./management-pages"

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
  pageID: 101 | 105 | 106 | 109,
  configure?: (navigation: ReturnType<typeof createManagementNavigation>) => void,
  catalogOverride: CatalogView = readyCatalog,
  targetOverride: CatalogTarget | undefined = target,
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
    return renderToString(() => (
      <RemoteProvider createStore={() => ({ ...store, load: async () => {} })}>
        <ManagementPage
          navigation={navigation}
          pageID={pageID}
          phoneLayout={false}
          target={targetOverride}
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
  test("system overview renders pixel landscape band and compact Manage list without stats grid or status footer", () => {
    const html = renderManagementPage(101)
    expect(html).toContain('data-management-page="101"')
    expect(html).toContain("mg-band--landscape")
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

  test("skills page renders full-width search, roomy scrollable rows, source/scope/autoinvoke metadata, and truthful session state", () => {
    const html = renderManagementPage(105)
    expect(html).toContain('data-management-page="105"')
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
    expect(listMarkup).toContain("sk_alpha")
    expect(listMarkup).not.toContain(longSkillDescription)
    expect(detailMarkup).toContain(longSkillDescription)
    expect(detailMarkup).toContain("Project")
    expect(detailMarkup).toContain("Auto-invoke")
    expect(detailMarkup).toContain("No active Session")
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
    expect(detailMarkup).not.toContain("<button")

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
    expect(idOnlyHtml).toContain("Tools unreported")
    expect(idOnlyHtml).toContain("zero-tools-plugin")
    expect(idOnlyHtml).toContain("No tools")
    expect(idOnlyHtml).not.toContain("Built-in")
    expect(idOnlyHtml).not.toContain("Extension")
    const idOnlyDetail = idOnlyHtml.slice(idOnlyHtml.indexOf('aria-label="Selected plugin details"'))
    expect(idOnlyDetail).toContain("<dt>Kind</dt><dd>Not reported</dd>")
    expect(idOnlyDetail).toContain("<dt>Tools</dt><dd>Not reported</dd>")

    const emptyToolsHtml = renderManagementPage(
      106,
      (nav) => { nav.set("plugin", "zero-tools-plugin") },
      { ...readyCatalog, plugins: [{ id: "id-only-plugin" }, { id: "zero-tools-plugin", tools: [] }] },
    )
    const emptyToolsDetail = emptyToolsHtml.slice(emptyToolsHtml.indexOf('aria-label="Selected plugin details"'))
    expect(emptyToolsDetail).toContain("<dt>Kind</dt><dd>Not reported</dd>")
    expect(emptyToolsDetail).toContain("<dt>Tools</dt><dd>None (0 tools)</dd>")
  })

  test("management-console.css scopes 375px first-fold rules for #105/#106 without touching other routes", async () => {
    const css = await Bun.file(new URL("./management-console.css", import.meta.url)).text()
    expect(css).toContain('.app--settings:has([data-management-page="105"], [data-management-page="106"]) .status-footer--standalone')
    expect(css).toContain(':is([data-management-page="105"], [data-management-page="106"]) .mg-list--roomy')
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
})
