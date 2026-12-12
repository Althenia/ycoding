import { describe, expect, test } from "bun:test"
import { declarationsWhere, readStylesheet, type Declarations, type Stylesheet } from "../../styles/css-rules"

const read = (name: string) => Bun.file(new URL(name, import.meta.url)).text()
const remoteCSS = () => Bun.file(new URL("../../styles/remote.css", import.meta.url)).text()
const rule = (css: string, selector: string) => css.match(new RegExp(`(?:^|\\n)${selector.replace(/[.[\]"=]/g, "\\$&")}\\s*\\{([^}]*)\\}`))?.[1] ?? ""

describe("machine and device presentation", () => {
  test("renders no secondary hostname line in Machine or Devices", async () => {
    const [tsx, alias] = await Promise.all([read("settings.tsx"), read("device-alias.css")])
    expect(tsx).not.toContain("machine-row__hostname")
    expect(tsx).not.toContain("device__hostname")
    expect(alias).not.toContain("hostname")
  })

  test("keeps hostname data for tooltips, edit labels and removal identification", async () => {
    const tsx = await read("settings.tsx")
    expect(tsx).toContain("data-tooltip={machine().name}")
    expect(tsx).toContain("`Name for ${machine().name}`")
    expect(tsx).toContain("`Remove ${device.name}`")
  })

  test("describes account-shared names without a hostname subtitle", async () => {
    const tsx = await read("settings.tsx")
    const scope = tsx.match(/id="machine-row-scope"[^>]*>([^<]*)</)?.[1] ?? ""
    expect(scope).toMatch(/shared across your account's browsers/)
    expect(scope).not.toMatch(/hostname|beneath/i)
  })

  test("lists machines as a vertical stack of compact rows without horizontal scrolling", async () => {
    const css = await read("device-alias.css")
    const list = rule(css, ".machine-row")
    expect(list).toContain("flex-direction: column")
    expect(css).not.toMatch(/overflow-x|scroll-snap/)
    const item = rule(css, ".machine-row__item")
    expect(item).toContain("grid-template-columns")
    expect(item).not.toMatch(/flex:|max-inline-size|scroll-snap/)
    expect(rule(css, ".machine-row .button")).toContain("min-block-size: var(--yc-hit-min)")
  })

  test("sizes Keep machine awake status to its content", async () => {
    const [css, settings] = await Promise.all([remoteCSS(), read("settings.css")])
    expect(rule(css, ".machine-awake__status")).not.toContain("min-block-size")
    expect(settings).not.toMatch(/machine-awake__status\s*\{[^}]*min-block-size/)
  })

  test("Atelier gap: Machine shows the selected machine as a visible label and value", async () => {
    const [tsx, css, alias] = await Promise.all([read("settings.tsx"), read("settings.css"), read("device-alias.css")])
    expect(tsx).toMatch(/class="defs__row machine-selected"[^>]*>\s*<span class="defs__key machine-selected__label" id="machine-selected-label">Selected machine<\/span>/)
    expect(rule(css, ".settings .machine-selected__label")).toContain("var(--yc-font-mono)")
    expect(rule(alias, ".machine-row__edit svg")).not.toContain("color:")
    expect(rule(alias, '.machine-row__item[aria-current="true"]')).toContain("background: var(--yc-accent-tonal)")
  })
})

const declared = (sheet: Stylesheet, selector: string, conditioned = false): Declarations =>
  declarationsWhere(sheet, (candidate) => (conditioned ? candidate.conditions.length > 0 : candidate.conditions.length === 0) && candidate.header.split(",").map((part) => part.trim()).includes(selector))

describe("icon-led Settings sections", () => {
  test("keeps the decorative icon outside the heading's accessible name", async () => {
    const tsx = await read("settings.tsx")
    const section = tsx.slice(tsx.indexOf("function Section("), tsx.indexOf("The account section shows"))
    expect(section).toContain('<Icon name={sectionIcons[props.category]} size={16} />')
    expect(section).toContain("<h2 id={props.id}>{props.title}</h2>")
    expect(section).toContain("aria-labelledby={props.id}")
    expect(section).toContain('<Show when={props.hint}><p class="settings__hint">{props.hint}</p></Show>')
    expect(section).toContain('<div class="settings__body">{props.children}</div>')
    expect(section.indexOf("<Icon")).toBeLessThan(section.indexOf("<h2"))
    expect(tsx).not.toContain("settings__ordinal")
  })

  test("uses the Ledger section icons for Machine, Appearance, Notifications, Permissions and App", async () => {
    const tsx = await read("settings.tsx")
    const icons = tsx.slice(tsx.indexOf("const sectionIcons = {"), tsx.indexOf("} as const satisfies"))
    for (const [category, icon] of [["Machine", "monitor"], ["Appearance", "sparkles"], ["Notifications", "bell"], ["Permissions", "shield"], ["App", "monitor"]]) expect(icons).toContain(`${category}: "${icon}"`)
    expect(tsx).toContain('<Section id="permission-settings" category="Permissions" title="Permissions" hint="Rules you saved with Always allow.">')
    expect(tsx).toContain('hint="Notification settings for this browser."')
  })

  test("keeps every Settings section in order without counters or accordions", async () => {
    const css = await readStylesheet("remote.css")
    expect(declared(css, ".settings")["counter-reset"]).toBeUndefined()
    expect(declared(css, ".settings__section")["counter-increment"]).toBeUndefined()
    expect(declared(css, ".settings__ordinal::before")).toEqual({})
    const tsx = await read("settings.tsx")
    expect(tsx.match(/<Section\b/g)?.length).toBe(10)
    const shell = await Bun.file(new URL("./shell.tsx", import.meta.url)).text()
    expect(shell).toContain("<Show when={!props.phoneLayout}><OfficeSettings office={props.office} /></Show>")
    expect(shell).not.toMatch(/settings-accordion|aria-expanded[^\n]*settings__section/)
  })
})

describe("open Settings surfaces", () => {
  test("separates records with space rather than frames or rules", async () => {
    const css = await readStylesheet("remote.css")
    for (const selector of [".account-card", ".device-table", ".list", ".notification-table"]) {
      const surface = declared(css, selector)
      expect(surface.border === undefined || surface.border === "0").toBe(true)
      expect(surface["border-radius"] === undefined || surface["border-radius"] === "0").toBe(true)
    }
    expect(declared(css, ".device-table__head").background).toBe("transparent")
    expect(declared(css, ".notification-table thead th").background).toBe("transparent")
    for (const selector of [".settings__section", ".device-table__head", ".device-table .device + .device", ".defs__row + .defs__row", ".list__row + .list__row"]) {
      expect(declared(css, selector)["border-block-start"]).toBeUndefined()
      expect(declared(css, selector)["border-block-end"]).toBeUndefined()
    }
    expect(declared(css, ".device-table .device")["border-radius"]).toBe("var(--yc-radius-card)")
  })

  test("keeps each Settings section open: no frame, plane or inset", async () => {
    const css = await readStylesheet("../remote/ui/settings.css")
    const section = declared(css, ".settings > .settings__section")
    expect(section.display).toBe("grid")
    for (const property of ["border", "border-radius", "background", "padding"]) expect(section[property], property).toBeUndefined()
    const conditioned = declarationsWhere(css, (candidate) => candidate.conditions.length > 0 && candidate.header === ".settings > .settings__section")
    for (const property of ["border", "border-radius", "background", "padding", "box-shadow"]) expect(conditioned[property], property).toBeUndefined()
  })

  test("Ledger: from 1280px each section sets its heading in a sticky margin column beside its body", async () => {
    const css = await readStylesheet("../remote/ui/settings.css")
    const wide = (header: string) => declarationsWhere(css, (candidate) => candidate.header === header && candidate.conditions.includes("@media (min-width: 1280px)"))
    expect(wide(".settings > .settings__section")["grid-template-columns"]).toBe("minmax(0, 15rem) minmax(0, 1fr)")
    expect(wide(".settings > .settings__section > .settings__head")).toMatchObject({ position: "sticky", "align-self": "start" })
    expect(declared(css, ".settings__body")).toMatchObject({ display: "grid", gap: "var(--yc-space-4)", "min-inline-size": "0" })
    expect(declared(css, ".settings .settings__head")["grid-template-columns"]).toBe("minmax(0, 1fr)")
  })

  test("shows Appearance and Office choices as tonal rectangular segments, never pills", async () => {
    const settings = await readStylesheet("../remote/ui/settings.css")
    expect(declared(settings, ".settings .filters .filters__option")["border-radius"]).toBe("var(--yc-radius-control)")
    expect(declared(settings, ".settings .scheme-select .custom-select__trigger")["border-radius"]).toBe("var(--yc-radius-control)")
    expect(declared(settings, ".settings .filters .filters__option").background).toBeUndefined()
    const active = declared(await readStylesheet("docs.css"), ".filters__option--active")
    expect(active.background).toBe("var(--yc-accent-tonal)")
    expect(declared(await readStylesheet("remote.css"), ".appearance-segments .filters__option--active")).toEqual({})
  })
})

describe("Ledger Settings composition", () => {
  test("renders Machine, Appearance, Notifications, Permissions and App first in document order", async () => {
    const shell = await Bun.file(new URL("./shell.tsx", import.meta.url)).text()
    const page = shell.slice(shell.indexOf("function SettingsPage"))
    const positions = ["<MachineSettings phoneLayout={props.phoneLayout} />", "<AppearanceSettings />", "<NotificationSettings />", "<PermissionSettings />", "<AppSettings />", "<LatencySettings />", "<AccountSettings />", "<DeviceSettings />", "<OfficeSettings office={props.office} />", "<ExternalNotificationSettings />"].map((element) => page.indexOf(element))
    expect(positions.every((position, index) => position > -1 && (index === 0 || position > positions[index - 1]!))).toBe(true)
    expect(await read("settings.css")).not.toMatch(/(^|[\s;{])order\s*:/m)
  })

  test("names the selected machine with its connection status and keeps its label for assistive technology", async () => {
    const tsx = await read("settings.tsx")
    expect(tsx).toContain('id="machine-selected-name"')
    expect(tsx).toContain('<span class="machine-selected__status" data-tone={connection().tone}>{connection().label}<Show when={connection().tone === "online"}><Icon name="check" size={16} /></Show></span>')
    expect(tsx).toContain('id="machine-selected-name" class="machine-selected__name" aria-labelledby="machine-selected-label"')
    const css = await read("settings.css")
    expect(rule(css, ".machine-selected__name")).toContain("font: var(--yc-weight-medium) var(--yc-size-md)/var(--yc-leading-md) var(--yc-font-sans)")
    expect(rule(css, ".machine-selected__status")).toContain("var(--yc-font-mono)")
  })

  test("drops the page subtitle and keeps Settings rows free of rules", async () => {
    const [css, shell] = await Promise.all([read("settings.css"), Bun.file(new URL("./shell.tsx", import.meta.url)).text()])
    const page = shell.slice(shell.indexOf("function SettingsPage"))
    expect(page).not.toContain("page-head__support")
    expect(rule(css, ".app--settings .page-head__title")).toContain("font-size: var(--yc-size-3xl)")
    expect(rule(css, ".app--settings .page-head__title")).toContain("font-weight: var(--yc-weight-regular)")
    expect(css).not.toMatch(/border-block-(start|end)/)
  })

  test("keeps one shared measure for Settings and preserves the switch and disclosure controls", async () => {
    const [css, tsx] = await Promise.all([read("settings.css"), read("settings.tsx")])
    const shared = await readStylesheet("remote.css")
    for (const selector of [".app--settings .page-head", ".app--settings .pane"]) {
      expect(declared(shared, selector)).toMatchObject({ "inline-size": "min(100%, 64rem)", "margin-inline": "auto" })
      expect(declared(shared, selector, true)["inline-size"]).toBeUndefined()
    }
    expect(css).not.toContain("520px")
    expect(css).toContain("grid-template-columns: minmax(0, 1fr)")
    const toggle = rule(css, ".machine-awake .switch input")
    expect(toggle).toContain("border: 1px solid var(--yc-line-field)")
    expect(toggle).toContain("background: transparent")
    expect(rule(css, ".machine-awake .switch")).toContain("flex-direction: row-reverse")
    expect(tsx).toContain('<input type="checkbox" role="switch" aria-labelledby="machine-awake-label"')
    expect(rule(css, ".settings__action")).toContain("border-radius: var(--yc-radius-control)")
    expect(css).not.toContain("settings__pill")
    expect(tsx).toContain('<button type="button" class="settings__action" aria-expanded={open()} aria-controls="permission-settings-rules"')
  })
})

describe("Web latency report", () => {
  test("counts the tab-only connection trace, copies it with the samples, and clears both", async () => {
    const tsx = await read("settings.tsx")
    expect(tsx).toContain("const text = () => JSON.stringify({ version: 1, ...report() }, null, 2)")
    expect(tsx).toContain("`Connection trace: ${report().trace.length} events (up to 40), kept in this tab only.`")
    expect(tsx).toContain("disabled={report().samples.length === 0 && report().trace.length === 0}")
    expect(tsx).toContain("remote.store.latency.clear(); remote.store.latency.clearTrace(); setReport(remote.store.latency.snapshot())")
  })
})
