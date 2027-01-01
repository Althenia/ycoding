import { expect, test } from "bun:test"
import { toastDuration } from "../remote/ui/toast-timer"
import { DEFAULT_CANVAS } from "../theme/theme"
import { declarationsWhere, readStylesheet } from "./css-rules"

const rule = async (file: string, selector: string) => declarationsWhere(await readStylesheet(file), (item) => item.header === selector && !item.conditions.length)

test("Signal matches browser chrome, the offline fallback and installed launch colors", async () => {
  const offline = await Bun.file(new URL("../../public/offline.html", import.meta.url)).text()
  const manifest = await Bun.file(new URL("../../public/manifest.webmanifest", import.meta.url)).json()
  const light = { ...await rule("tokens.css", ":root"), ...await rule("tokens.css", ':root[data-scheme="default"]:not(:has(.app, main.phone))') }
  const dark = { ...await rule("tokens.css", '[data-theme="dark"]'), ...await rule("tokens.css", ':root[data-scheme="default"][data-theme="dark"]:not(:has(.app, main.phone))') }
  expect(DEFAULT_CANVAS).toEqual({ light: "#fbf9f4", dark: "#0b0e15" })
  expect(manifest).toMatchObject({ background_color: DEFAULT_CANVAS.dark, theme_color: DEFAULT_CANVAS.dark })
  for (const palette of [light, dark]) {
    expect(offline).toContain(`--bg: ${palette["--yc-plane-canvas"]};`)
    expect(offline).toContain(`--action-bg: ${palette["--yc-accent-solid"]};`)
  }
  expect(dark).toMatchObject({ "--yc-plane-chrome": "#181b23", "--yc-plane-hover": "#272a32", "--yc-accent-ink": "#adc6ff", "--yc-danger-ink": "#ffb4a1", "--yc-success-ink": "#62dcad" })
})

test("the grid stays crisp behind lit paper and the moving view marker", async () => {
  const bar = "../remote/ui/top-bar.css"
  expect((await rule(bar, ".app"))["background-image"]).not.toContain("grain")
  expect((await rule(bar, ".atelier-tabs__indicator")).border).toContain("var(--yc-accent-graphic)")
  expect((await rule("../remote/ui/board.css", ".sheet.board-sheet"))["background-image"]).toContain("var(--sheet-hue)")
  const bubble = await rule("../remote/ui/transcript.css", ".transcript-message__bubble")
  expect(bubble.border).toContain("var(--yc-line-divider)")
  expect(bubble.background).toBe("var(--yc-plane-recess)")
  expect(bubble["box-shadow"]).toBe("none")
})

test("dialogs and commands separate headers from results, and feedback respects motion preferences", async () => {
  expect((await rule("../ui/modal.css", ".overlay__head")).background).toBe("var(--yc-plane-chrome)")
  expect((await rule("../remote/ui/command-palette.css", ".command-palette__search:focus-within"))["box-shadow"]).toContain("var(--yc-focus)")
  expect((await rule("../ui/button.css", ".button")).transition).toContain("var(--yc-motion-feedback-dur)")
  expect((await rule("../ui/button.css", ".button:active")).translate).toContain("var(--yc-motion-travel)")
})

test("management and companion surfaces distinguish live values and selected records", async () => {
  expect((await rule("remote.css", ".companion__header")).background).toBe("var(--yc-plane-chrome)")
  expect((await rule("../remote/ui/usage.css", ".usage-chart__bar")).fill).toBe("var(--yc-line-field)")
  expect((await rule("../remote/ui/projects.css", '.project-meter__track > span[data-on="true"]')).background).toBe("var(--yc-accent-graphic)")
  expect((await rule("../remote/office/office.css", ".office-roster__row--selected"))["box-shadow"]).toContain("var(--yc-accent-graphic)")
  expect((await rule("../remote/ui/notifications.css", ".yc-notification-panel__head")).background).toBe("var(--yc-plane-chrome)")
})

test("the toast progress rail and its real dismissal timer share the same duration", async () => {
  expect((await rule("tokens.css", ":root"))["--yc-dur-toast"]).toBe(`${toastDuration}ms`)
  expect((await rule("../remote/ui/notifications.css", ".yc-toast__progress")).animation).toContain("var(--yc-dur-toast)")
})

test("Signal lays out navigation, chronology and phone lanes in their own tracks", async () => {
  const desktop = await readStylesheet("remote.css")
  const switcher = declarationsWhere(desktop, item => item.header === ".app .overlay--sessions-sheet .overlay__body" && item.conditions.includes("@media (min-width: 768px)"))
  expect(switcher["grid-template-columns"]).toBe("12rem minmax(0, 1fr)")
  expect((await rule("../remote/ui/timeline.css", ".swimlanes__time"))["grid-column"]).toBe("1")
  expect((await rule("../remote/ui/board.css", ".board-zoom"))["flex-direction"]).toBe("row")
  const narrow = await readStylesheet("../remote/ui/board.css")
  expect(declarationsWhere(narrow, item => item.header === ".canvas__lane-head" && item.conditions.includes("@media (max-width: 767px)")).display).toBe("flex")
})

test("Signal keeps real workspace selection, navigation and command groups reachable across widths", async () => {
  const ui = (file: string) => Bun.file(new URL(`../remote/ui/${file}.tsx`, import.meta.url)).text()
  const landing = await ui("new-session")
  expect(landing).toContain('class="landing-workspaces"')
  expect(landing).toContain("setWorkspaceID(item.id)")
  expect(landing).toContain('to="/remote/sessions"')
  const shell = await ui("shell")
  expect(shell).toContain('class="sessions-drawer__rail"')
  expect(shell).toContain("<SettingsPage office={office}")
  expect(await ui("settings-page")).toContain('<nav aria-label="Settings sections"')
  expect(shell).toContain('class="sign-in__trust"')
  expect(shell).toContain('<SuitePages screen={usageScreen() ?? 117} group="Usage reports"')
  expect(await ui("usage")).toContain('<nav class="usage-toggle" aria-label="Usage views"')
  const projects = await ui("projects")
  expect(projects).toContain('class="textarea project-create__outcome"')
  expect(projects).toContain('<details class="project-field project-field--disclosure"><summary class="project-field__summary"><span>Workspace</span>')
  expect(projects).toContain('<details class="project-field project-field--disclosure"><summary class="project-field__summary"><span>Master session</span>')
  expect(projects).toContain('class="project-actions project-create__actions"')
  expect(projects).not.toContain("project-step")
  expect(await ui("command-palette")).toContain('class="command-palette__categories"')
  expect(await ui("team-view")).toContain('class="team-view__review-head"')
})
