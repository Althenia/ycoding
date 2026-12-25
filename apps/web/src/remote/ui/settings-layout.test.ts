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
    expect(tsx).toContain('<SettingsRow label="Saved permissions" hint="Rules you saved with Always allow.">')
    expect(tsx).toContain('hint="Notification settings for this browser."')
  })

  test("keeps every Settings section in order without counters or accordions", async () => {
    const css = await readStylesheet("remote.css")
    expect(declared(css, ".settings")["counter-reset"]).toBeUndefined()
    expect(declared(css, ".settings__section")["counter-increment"]).toBeUndefined()
    expect(declared(css, ".settings__ordinal::before")).toEqual({})
    const tsx = await read("settings.tsx")
    const sectionStarts = [...tsx.matchAll(/<Section\b/g)].map((match) => match.index)
    const sectionIDs = sectionStarts.map((start) => {
      let depth = 0
      let end = start
      while (end < tsx.length) {
        const ch = tsx[end]
        if (ch === "{") depth += 1
        else if (ch === "}") depth -= 1
        else if (ch === ">" && depth === 0) break
        end += 1
      }
      const openTag = tsx.slice(start, end + 1)
      return openTag.match(/\bid="([^"]+)"/)?.[1]
    })
    expect(sectionIDs.every((id): id is string => Boolean(id))).toBe(true)
    expect(sectionIDs).toEqual([
      "machine-settings",
      "external-notification-settings",
      "app-settings",
      "privacy-mac-grants",
      "privacy-data-settings",
      "latency-settings",
      "account-settings",
      "device-settings",
      "appearance-settings",
      "office-settings",
      "notification-settings",
    ])
    const shell = await read("settings-page.tsx")
    expect(shell).toContain("<OfficeSettings office={props.office} registerReset={registerReset} />")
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
  test("shows the searchable settings categories in reading order without CSS reordering", async () => {
    const navigation = await import("./settings-navigation")
    expect(navigation.settingsPages.map((page) => page.title)).toEqual([
      "Appearance", "Workspace", "Notifications", "Keyboard shortcuts", "Office",
      "Models & providers", "Agents & skills", "Voice & audio", "Meetings", "Live Control",
      "Machine & pairing", "Integrations", "Privacy & permissions", "App & diagnostics", "Account & devices",
    ])
    expect(await read("settings-page.css")).not.toMatch(/(^|[\s;{])order\s*:/m)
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
    expect(tsx).toContain('<button type="button" class="button preferences__select-action" aria-expanded={open()} aria-controls="permission-settings-rules"')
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

describe("v3 Settings page W102, W25, and presentation contracts", () => {
  test("settings-page.css follows W102 reduced motion without blanket !important kills or cursor rules", async () => {
    const css = await read("settings-page.css")
    expect(css).not.toContain("@media (prefers-reduced-motion: reduce)")
    expect(css).not.toMatch(/(?:animation|transition)\s*:\s*none\s*!important/)
    expect(css).toContain("@media (prefers-reduced-motion: no-preference)")
    expect(css).not.toMatch(/(^|[\s;{])cursor\s*:/m)
    expect(css).toMatch(/\.preferences__back\s*\{[^}]*inline-size:\s*auto/)
    expect(css).toMatch(/\.preferences\s+\.meeting-settings__head\s+h1\s*\{\s*display:\s*none/)
  })

  test("renders v3 account footer, pill Sandbox switch, header Reset on 52, no redundant 51/53 h2s, v3 notification/office controls, and compact density", async () => {
    const [pageTsx, pageCss] = await Promise.all([read("settings-page.tsx"), read("settings-page.css")])
    expect(pageTsx).toContain('class="preferences__person"')
    expect(pageTsx).toContain('class="preferences__person-avatar"')
    expect(pageTsx).toContain("<small>Account & devices</small>")
    expect(pageTsx).toContain('<SwitchControl')
    expect(pageTsx).toMatch(/label="Sandbox"[\s\S]{0,180}disabled=\{!enabled\(\)\}/)
    const resetGuard = pageTsx.match(/<Show when=\{([^}]+)\}>\s*<button type="button" class="preferences__reset"/)?.[1] ?? ""
    for (const condition of ["[49, 50, 51, 52, 53, 54, 57, 58, 59, 60, 61, 62, 63]", "voiceOverview()"]) {
      expect(resetGuard).toContain(condition)
    }
    for (const id of [49, 50, 51, 52, 53, 56, 57, 62]) {
      const arm = pageTsx.match(new RegExp(`<Match when=\\{current\\(\\)\\.id === ${id}\\}>((?:(?!<\\/Match>)[\\s\\S])*)<\\/Match>`))?.[1] ?? ""
      expect(arm, `Match arm ${id} must register reset handler`).toContain("registerReset={registerReset}")
    }
    expect(pageTsx).not.toContain(">Reset shortcuts</button>")
    expect(pageCss).toContain(".preferences__person-avatar")
    expect(pageCss).toContain("#notification-settings")
    expect(pageCss).toContain("#office-settings")
    expect(pageCss).toContain(".preferences .notification-table .switch input")
    expect(pageCss).toContain(".preferences .office-settings .filters")
    expect(pageCss).toMatch(/:root\[data-density="Compact"\][\s\S]{0,240}\.preferences \.settings \.list__row/)
    expect(pageCss).toMatch(/:root\[data-density="Compact"\][\s\S]{0,240}\.preferences \.defs__row/)
  })

  test("aligns Settings rail/button geometry, search input padding, mobile wrapping specificity, and grid containment with v3", async () => {
    const pageCss = await read("settings-page.css")
    expect(pageCss).toMatch(/\.preferences__rail\s+input\s*\{[^}]*padding:\s*0/)
    expect(pageCss).toMatch(/\.preferences__themes\s*\{[^}]*margin-block-end:\s*8px/)
    expect(pageCss).toMatch(/\.preferences__rail\s+button[^{]*\{[^}]*border-radius:\s*10px/)
    expect(pageCss).toMatch(/\.preferences\s+\.settings__body\s*\{[^}]*grid-template-columns:\s*minmax\(0,\s*1fr\)/)
    expect(pageCss).toMatch(/\.preferences\s+\.settings\s+\.preferences__accent-row\s*>\s*\.list__label\s*\{[^}]*flex:\s*1\s+0\s+100%/)
    expect(pageCss).toMatch(/@media\s*\(max-width:\s*760px\)[\s\S]*\.preferences__themes\s*\{[^}]*gap:\s*14px/)
    expect(pageCss).toMatch(/@media\s*\(max-width:\s*760px\)[\s\S]*\.preferences__swatches\s*\{[^}]*gap:\s*10px/)
  })

  test("aligns Appearance order, Office v3 row order and switches, select/key styling, and defs hint wrapping", async () => {
    const [settingsTsx, pageTsx, pageCss] = await Promise.all([
      read("settings.tsx"),
      read("settings-page.tsx"),
      read("settings-page.css"),
    ])
    const appearance = settingsTsx.slice(settingsTsx.indexOf("export function AppearanceSettings("), settingsTsx.indexOf("const presentationOptions:"))
    expect(appearance.indexOf("<Show when={props.accentRow}>")).toBeGreaterThan(-1)
    expect(appearance.indexOf("Named theme")).toBeGreaterThan(appearance.indexOf("<Show when={props.accentRow}>"))

    const office = settingsTsx.slice(settingsTsx.indexOf("export function OfficeSettings("), settingsTsx.indexOf("export function VoiceSettings("))
    const ids = ["office-view", "office-labels", "office-follow", "office-bubbles", "office-quality", "office-motion"]
    const positions = ids.map((id) => office.indexOf(`id="${id}"`))
    expect(positions.every((pos) => pos > -1)).toBe(true)
    expect([...positions].sort((a, b) => a - b)).toEqual(positions)
    expect(office).toContain('label="Speech bubbles"')
    expect(office).toContain('<SelectRow id="office-bubbles"')
    expect(office).toContain('<SelectRow id="office-quality"')
    expect(office).toMatch(/<OfficeSwitchRow[^>]*id="office-labels"/)
    expect(office).toMatch(/<OfficeSwitchRow[^>]*id="office-follow"/)

    expect(pageTsx).toContain('class="preferences__link-action"')
    expect(pageCss).toMatch(/\.preferences__theme\s*\{[^}]*1\.45/)
    expect(pageCss).toMatch(/\.preferences\s+select\s*\{[^}]*background:\s*var\(--pref-field\)/)
    expect(pageCss).toMatch(/\.preferences__key-button\s*\{[^}]*var\(--yc-font-mono\)/)
    expect(pageCss).toMatch(/\.preferences\s+\.defs__row\s*>\s*\.defs__value\s*>\s*\.field__hint\s*\{[^}]*flex-basis:\s*100%/)
  })

  test("shows usable Office settings at phone width while keeping Office floor vs detailed map distinct", async () => {
    const [settingsTsx, pageTsx] = await Promise.all([read("settings.tsx"), read("settings-page.tsx")])
    const officeMatch = pageTsx.match(/<Match when=\{current\(\)\.id === 53\}>[\s\S]*?<\/Match>/)?.[0] ?? ""
    expect(officeMatch).toContain("<OfficeSettings office={props.office} registerReset={registerReset} />")
    expect(officeMatch).not.toContain("Office view is available on wider screens.")
    expect(officeMatch).not.toMatch(/when=\{!props\.phoneLayout\}/)
    expect(officeMatch).toMatch(/Office floor/i)
    expect(officeMatch).toMatch(/wider screens/i)
    expect(settingsTsx).toContain("detailed map")
    expect(settingsTsx).toContain("Office floor")
  })

  test("omits standalone status footer on Settings, aligns breadcrumb header, uses dynamic account footer, and keeps Appearance help/named-theme non-displacing", async () => {
    const [shellTsx, settingsTsx, pageTsx, pageCss] = await Promise.all([
      read("shell.tsx"),
      read("settings.tsx"),
      read("settings-page.tsx"),
      read("settings-page.css"),
    ])
    expect(shellTsx).toContain("!audioScreen() && !composerHostsFooter() && !settingsVisible()")
    expect(pageTsx).not.toContain(">Personal<small>")
    expect(pageTsx).toContain('<Icon name="chevron-left" size={17} />')
    expect(pageTsx).toContain('<Icon name="chevron-right" size={16} />')
    expect(settingsTsx).toContain('aria-controls="appearance-help"')
    expect(settingsTsx).toContain('id="appearance-help"')
    expect(settingsTsx).toContain('class="list__row preferences__scheme-row"')
    expect(pageCss).toContain(".app--settings:not(.app--meetings) .top-bar .top-bar__wordmark")
    expect(pageCss).toContain(".app--settings:not(.app--meetings) .top-bar .top-bar__slash")
    expect(pageCss).toContain(".app--settings:not(.app--meetings) .top-bar .top-bar__menu")
    expect(pageCss).toContain(".app--settings:not(.app--meetings) .top-bar .top-bar__caret")
    expect(pageCss).toContain(".preferences .settings .list__row.preferences__scheme-row")
  })

  test("keeps Settings top-bar CSS visible for RemoteConnection alongside active device and Close settings", async () => {
    const [pageCss, topBarCss, sharedCss] = await Promise.all([
      readStylesheet("../remote/ui/settings-page.css"),
      readStylesheet("../remote/ui/top-bar.css"),
      readStylesheet("remote.css"),
    ])
    const hiddenConnectionRules = [pageCss, topBarCss, sharedCss].flatMap((sheet) =>
      sheet.rules.filter((candidate) =>
        /\.remote-connection(?![\w-])/.test(candidate.header) &&
        (candidate.declarations.display === "none" || candidate.declarations.visibility === "hidden" || candidate.declarations.opacity === "0"),
      ),
    )
    expect(hiddenConnectionRules).toEqual([])
    const settingsEnd = declared(pageCss, ".app.app--settings:not(.app--meetings) .top-bar .top-bar__end")
    expect(settingsEnd.display).toBe("flex")
    expect(settingsEnd["align-items"]).toBe("center")
    const note = declared(pageCss, ".top-bar__settings-note")
    expect(note["white-space"]).toBe("nowrap")
    expect(note.display).not.toBe("none")
    const narrowNote = declarationsWhere(pageCss, (candidate) =>
      candidate.header === ".top-bar__settings-note" && candidate.conditions.includes("@media (max-width: 500px)"),
    )
    expect(narrowNote.display).toBe("none")
    const closeButton = declared(pageCss, ".top-bar__settings-close")
    expect(closeButton.display).toBe("grid")
    expect(closeButton["inline-size"]).toBe("34px")
    expect(closeButton["block-size"]).toBe("34px")
    const hiddenCloseRules = pageCss.rules.filter((candidate) =>
      candidate.header.includes(".top-bar__settings-close") && candidate.declarations.display === "none",
    )
    expect(hiddenCloseRules).toEqual([])
  })

  test("scopes inner preferences scroll rules away from SuitePages so Session library shares workspace__scroll", async () => {
    const [pageCss, screenCss] = await Promise.all([read("settings-page.css"), read("screen-index.css")])
    expect(pageCss).toContain(".app--settings .workspace__scroll:has(> .route-panel--active > .preferences:not(.suite-page))")
    expect(pageCss).toContain(".route-panel:has(> .preferences:not(.suite-page))")
    expect(pageCss).not.toMatch(/\.route-panel:has\(>\s*\.preferences\)\s*\{/)
    expect(pageCss).toMatch(/\.preferences:not\(\.suite-page\)\s*\{[^}]*block-size:\s*100%/)
    expect(pageCss).toMatch(/\.preferences:not\(\.suite-page\)\s*>\s*\.preferences__body\s*\{[^}]*overflow:\s*auto/)
    expect(screenCss).toMatch(/\.preferences\.suite-page\s*\{[^}]*block-size:\s*auto/)
    expect(screenCss).toMatch(/\.preferences\.suite-page\s*>\s*\.preferences__body\s*\{[^}]*overflow:\s*visible/)
  })

  test("compacts #opsNav to a single scrollable row on short narrow viewports without losing navigation or overriding --yc-header-h", async () => {
    const screenCss = await read("screen-index.css")
    const shortBlock = screenCss.match(/@media\s*\(max-width:\s*640px\)\s*and\s*\(max-height:\s*480px\)\s*\{[\s\S]*?\n\}/)?.[0] ?? ""
    expect(shortBlock).toContain("--yc-ops-nav-h: 40px")
    expect(shortBlock).toContain("display: flex")
    expect(shortBlock).toContain("overflow-x: auto")
    expect(shortBlock).not.toContain("display: none")
    expect(shortBlock).not.toContain("--yc-header-h")
    expect(screenCss).not.toMatch(/(^|[\s;{])cursor\s*:/m)
  })
})

test("on a phone, a long setting description keeps the full width and the latency consent stacks under its label", async () => {
  const css = await Bun.file(new URL("./settings-page.css", import.meta.url)).text()
  expect(css).toContain(".preferences__row:has(> .preferences__value) > .preferences__copy { min-inline-size: 220px; }")
  expect(css).toContain(".preferences .settings .office-settings .list__row:has(.filters) > .list__label,")
  expect(css).toContain(".preferences #latency-settings .defs__row { flex-direction: column;")
})

describe("Settings and management left menu", () => {
  test("aligns every menu item's icon and label to the leading edge in every width and theme", async () => {
    const sheet = await readStylesheet("../remote/ui/settings-page.css")
    expect(declared(sheet, ".preferences__rail nav button")["justify-content"]).toBe("flex-start")
  })
})
