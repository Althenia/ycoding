import { describe, expect, test } from "bun:test"
import { declarationsWhere, parseStylesheet, readStylesheet, type Rule } from "./css-rules"

const ui = async (name: string) => parseStylesheet(name, await Bun.file(new URL(`../remote/ui/${name}`, import.meta.url)).text())
const base = (rules: readonly Rule[], selector: string) => rules.filter((rule) => rule.header.split(",").map((part) => part.trim()).includes(selector) && rule.conditions.length === 0).reduce((all, rule) => ({ ...all, ...rule.declarations }), {} as Record<string, string>)

describe("Atelier polish tokens (R13)", () => {
  test("raised and lifted sheets layer a contact shadow, an ambient shadow and a 1px top highlight", async () => {
    const tokens = await readStylesheet("tokens.css")
    const root = declarationsWhere(tokens, (rule) => rule.header === ":root" && rule.conditions.length === 0)
    const dark = declarationsWhere(tokens, (rule) => rule.header === '[data-theme="dark"]' && rule.conditions.length === 0)
    for (const value of [root["--yc-elevation-raised"], root["--yc-elevation-lifted"], dark["--yc-elevation-raised"], dark["--yc-elevation-lifted"]]) {
      expect(value?.split(/,(?![^(]*\))/).length).toBe(4)
      expect(value).toContain("inset 0 1px 0 rgba(255, 255, 255,")
    }
  })

  test("the focus glow is a crisp cobalt edge plus a soft glow derived from the focus color, and the gate glow from the attention (warning) color of pending decisions", async () => {
    const root = declarationsWhere(await readStylesheet("tokens.css"), (rule) => rule.header === ":root" && rule.conditions.length === 0)
    expect(root["--yc-focus-glow"]).toStartWith("0 0 0 1px var(--yc-focus), 0 0 0 4px color-mix(in srgb, var(--yc-focus)")
    const dark = declarationsWhere(await readStylesheet("tokens.css"), (rule) => rule.header !== ":root" && rule.declarations["--yc-elevation-gate-glow"] !== undefined)
    for (const token of ["gate-glow", "gate-glow-peak", "gate-glow-low"]) for (const value of [root[`--yc-elevation-${token}`], dark[`--yc-elevation-${token}`]]) {
      expect(value).toContain("var(--yc-warning-graphic)")
      expect(value).not.toContain("danger")
    }
  })
})

describe("Atelier sheets, tabs and focus", () => {
  test("sheets rest raised, lift on hover only with a fine pointer and settle on press, and a gate rests flat on the desk", async () => {
    const board = (await ui("board.css")).rules
    expect(base(board, ".sheet.board-sheet")["box-shadow"]).toBe("var(--yc-elevation-raised)")
    const hover = board.find((rule) => rule.header === '.sheet.board-sheet:not([data-kind="gate"]):hover')
    expect(hover?.conditions).toEqual(["@media (hover: hover)"])
    expect(hover?.declarations).toMatchObject({ "box-shadow": "var(--yc-elevation-lifted)", transform: "translateY(calc(-1px * var(--yc-motion-travel)))" })
    expect(base(board, '.sheet.board-sheet:not([data-kind="gate"]):active').transform).toBe("none")
    expect(base(board, '.sheet.board-sheet[data-kind="gate"]')).toMatchObject({ "border-color": "var(--yc-warning-graphic)", "box-shadow": "var(--yc-elevation-raised), var(--yc-elevation-gate-glow)" })
    expect(base(board, ".sheet.board-sheet::before")).toMatchObject({ "inline-size": "3px", background: "var(--sheet-hue)" })
  })

  test("keyboard focus shows the cobalt glow and never a bare outline on sheets, tabs, Timeline controls and landing controls", async () => {
    const board = (await ui("board.css")).rules
    const topBar = (await ui("top-bar.css")).rules
    const composer = (await ui("composer.css")).rules
    const timeline = (await ui("timeline.css")).rules
    const landing = (await ui("landing.css")).rules
    expect(base(board, ".sheet.board-sheet:focus-visible")).toMatchObject({ outline: "none", "box-shadow": "var(--yc-elevation-raised), var(--yc-focus-glow)" })
    expect(base(topBar, ".atelier-tabs__tab:focus-visible")).toMatchObject({ outline: "none", "box-shadow": "var(--yc-focus-glow)" })
    for (const selector of [".board-zoom > button:focus-visible", ".needs-you:focus-visible"]) expect(base(board, selector)["box-shadow"]).toBe("var(--yc-focus-glow)")
    expect(base(composer, ".landing-card:focus-visible")["box-shadow"]).toBe("var(--yc-focus-glow)")
    expect(base(landing, ".landing-starter:focus-visible")).toMatchObject({ outline: "none", "box-shadow": "var(--yc-focus-glow)" })
    expect(base(timeline, ".swimlanes__graph").position).toBe("absolute")
    expect(base(timeline, ".swimlanes__card:focus-visible")).toMatchObject({ outline: "none", "box-shadow": "var(--yc-focus-glow)" })
  })

  test("the tab indicator glides on the spatial duration and is hidden until it has measured the selected tab", async () => {
    const topBar = (await ui("top-bar.css")).rules
    expect(base(topBar, ".atelier-tabs__indicator").opacity).toBe("0")
    const ready = base(topBar, ".atelier-tabs__indicator--ready")
    expect(ready.opacity).toBe("1")
    expect(ready.transition).toContain("translate var(--yc-motion-spatial-dur)")
  })

  test("numbers use tabular numerals on sheets and the top bar", async () => {
    for (const selector of [".board-sheet__title", ".board-sheet__live", ".board-sheet__meta", ".board-sheet__delta", ".board-sheet__well", ".board-zoom__value", ".needs-you"]) expect(base((await ui("board.css")).rules, selector)["font-variant-numeric"]).toBe("tabular-nums")
    for (const selector of [".top-bar__end", ".top-bar__title", ".top-bar__repository"]) expect(base((await ui("top-bar.css")).rules, selector)["font-variant-numeric"]).toBe("tabular-nums")
    expect(base((await ui("timeline.css")).rules, ".swimlanes__time")["font-variant-numeric"]).toBe("tabular-nums")
  })
})

describe("Atelier motion runs only where something is active (R14)", () => {
  test("Atelier loops stay on active marks, borders and wires, use loop duration tokens and can be turned off", async () => {
    const sheets = [await ui("board.css"), await ui("composer.css"), await ui("top-bar.css"), await ui("running-sessions.css")]
    const looping = sheets.flatMap((sheet) => sheet.rules.filter((rule) => (rule.declarations.animation ?? "").includes("infinite")))
    expect(looping.length).toBeGreaterThan(0)
    for (const rule of looping) {
      expect(rule.header).toMatch(/sheet-status|board-sheet__pulse|canvas__wire|canvas__arrowhead|needs-you|board-sheet\[data-(?:kind="gate"|working)\]|top-bar__activity-dot|running-sessions__item\[data-running\]/)
      expect(rule.declarations.animation).toMatch(rule.declarations.animation?.startsWith("status-echo ") ? /var\(--yc-dur-trace\)/ : /var\(--yc-dur-(breathe|flow)\)/)
    }
    const timeline = (await ui("timeline.css")).rules
    const timelineLoops = timeline.filter((rule) => (rule.declarations.animation ?? "").includes("infinite"))
    expect(timelineLoops.length).toBeGreaterThan(0)
    for (const rule of timelineLoops) {
      expect(rule.header).toStartWith(".timeline-view[data-live] ")
      expect(rule.declarations.animation).toMatch(/var\(--yc-dur-(breathe|flow)\)/)
    }
    const landingLoops = (await ui("landing.css")).rules.filter((rule) => (rule.declarations.animation ?? "").includes("infinite"))
    for (const rule of landingLoops) expect(rule.header).toContain(".living-canvas[data-live]")
    const off = (await ui("board.css")).rules.find((rule) => rule.header.includes('[data-animations="off"]'))
    expect(off?.header).toContain(".canvas__wire-path")
    expect(off?.header).toContain(".sheet-status__dot")
    const timelineOff = timeline.find((rule) => rule.header.includes('[data-animations="off"]'))
    for (const part of [".swimlanes__tip", ".swimlanes__glow", ".swimlanes__gate", ".swimlanes__card"]) expect(timelineOff?.header).toContain(part)
  })

  test("running status echoes expand and fade only on visible work without changing compact geometry", async () => {
    const remote = await readStylesheet("remote.css")
    const board = await ui("board.css")
    const bar = await ui("top-bar.css")
    const frames = remote.rules.filter((rule) => rule.conditions.includes("@keyframes status-echo"))
    expect(frames.map((rule) => rule.declarations)).toEqual([
      { "border-color": "color-mix(in srgb, var(--yc-accent-graphic) 80%, transparent)", transform: "scale(1)" },
      { "border-color": "transparent", transform: "scale(2.6)" },
    ])
    for (const dot of [".sheet-status__dot", ".top-bar__activity-dot"]) {
      expect(base(remote.rules, dot).position).toBe("relative")
      const ring = base(remote.rules, `${dot}::after`)
      expect(ring).toEqual({ position: "absolute", inset: "0", border: "var(--yc-border-width) solid var(--yc-accent-graphic)", "border-radius": "inherit", "pointer-events": "none" })
    }
    const echoes = [...board.rules, ...bar.rules].filter((rule) => rule.declarations.animation?.startsWith("status-echo"))
    expect(echoes).toHaveLength(2)
    for (const echo of echoes) {
      expect(echo.declarations).toEqual({ content: '""', animation: "status-echo var(--yc-dur-trace) var(--yc-ease-standard) infinite" })
      expect(echo.conditions.join(" ")).toContain("(prefers-reduced-motion: no-preference) and (forced-colors: none)")
      expect(echo.header).toStartWith(':root[data-motion="on"]:not([data-animations="off"])')
      expect(echo.header).toContain(":not([inert] *)")
    }
    expect(echoes[0]?.header).toContain('.canvas[data-visible] .board-sheet[data-working]')
    expect(echoes[0]?.header).toContain('.timeline-view[data-live] .swimlanes__card[data-state="running"]')
    expect(echoes[0]?.header).toContain('.sheet-status[data-status="running"] > .sheet-status__dot')
    expect(echoes[1]?.header).toContain('.app--selected:has(')
    expect(echoes[1]?.header).toContain('.canvas[data-visible], .timeline-view[data-live], .transcript-navigation[data-live]')
    expect(echoes[1]?.header).toEndWith('.top-bar__activity[data-tone="accent"] > .top-bar__activity-dot::after')
    expect(echoes[1]?.conditions.join(" ")).toContain("(min-width: 480px)")
  })

  test("entry animation is gated on a freshly mounted view, scales travel by the motion token and holds no loop", async () => {
    const board = (await ui("board.css")).rules
    const entry = base(board, ".canvas[data-entering] .sheet.board-sheet")
    expect(base((await ui("timeline.css")).rules, ".timeline-view[data-entering] .swimlanes__row").animation).toBe(entry.animation)
    expect(entry.animation).toBe("sheet-rise 330ms var(--yc-ease-reference, cubic-bezier(.2, .82, .26, 1)) backwards")
    const rise = board.find((rule) => rule.header === "from" && rule.conditions.includes("@keyframes sheet-rise"))
    expect(rise?.declarations.translate).toContain("var(--yc-motion-travel)")
    expect(board.filter((rule) => rule.declarations.animation?.startsWith("sheet-rise") && !rule.header.includes("[data-entering]"))).toEqual([])
  })

  test("Session entry keeps connectors in step and fades Focus and delayed placeholders in place (W149)", async () => {
    const board = (await ui("board.css")).rules
    const timeline = (await ui("timeline.css")).rules
    const rise = base(board, ".canvas[data-entering] .sheet.board-sheet").animation
    expect(base(board, ".canvas[data-entering] .canvas__wires").animation).toBe(rise)
    expect(base(timeline, ".timeline-view[data-entering] .swimlanes__graph").animation).toBe(rise)
    expect([...board, ...timeline].filter((rule) => rule.header.includes("[data-entering]") && rule.declarations["animation-delay"])).toEqual([])
    const fade = "yc-motion-fade var(--yc-motion-effect-dur) var(--yc-ease-entrance) backwards"
    expect(base((await ui("transcript-nav.css")).rules, ".transcript-navigation .transcript").animation).toBe(`${fade}, view-arrive var(--yc-motion-spatial-dur) var(--yc-ease-quint-out) backwards`)
    const loading = (await ui("loading.css")).rules
    expect(base(loading, ".loading-placeholder[data-visible]").animation).toBe(fade)
    expect(base(loading, ':root[data-animations="off"] .loading-placeholder__bar').animation).toBe("none")
  })

  test("reduced motion collapses animation and transition for every polished control through the shared rule", async () => {
    const baseSheet = await readStylesheet("base.css")
    const reduce = baseSheet.rules.find((rule) => rule.conditions.includes("@media (prefers-reduced-motion: reduce)") && rule.declarations["animation-name"] !== undefined)
    expect(reduce?.declarations).toMatchObject({ "animation-name": "none !important", "animation-duration": "0s !important", "transition-duration": "0s !important" })
  })
})

describe("Atelier landing and palette", () => {
  test("landing starters and recent cards are flat sheets on the desk and the headline is the serif display face", async () => {
    const composer = (await ui("composer.css")).rules
    expect(base((await ui("landing.css")).rules, ".landing-starter")["box-shadow"]).toBe("none")
    expect(base(composer, ".landing-card")["box-shadow"]).toBe("none")
    expect(base(composer, ".new-session-composer__headline").font).toContain("var(--yc-font-serif)")
    expect(base(composer, ".landing-card__title").font).toContain("var(--yc-font-serif)")
  })

  test("palette marks matches in cobalt weight and shows key hints on the right as plain mono text", async () => {
    const palette = (await ui("command-palette.css")).rules
    expect(base(palette, ".command-palette__match")).toMatchObject({ color: "var(--yc-accent-ink)", "font-weight": "var(--yc-weight-semibold)" })
    expect(base(palette, ".command-palette__keys")["font"]).toContain("var(--yc-font-mono)")
    expect(base(palette, ".command-palette__keys").border).toBeUndefined()
  })
})

describe("Atelier top bar priority, sheet labels and Canvas insets (W31, W32)", () => {
  const at = (rules: readonly Rule[], header: string, condition: string) => rules.filter((rule) => rule.header === header && rule.conditions.includes(condition)).reduce((all, rule) => ({ ...all, ...rule.declarations }), {} as Record<string, string>)

  test("status words never shrink below their label and the switcher title keeps 12ch before anything truncates", async () => {
    const bar = (await ui("top-bar.css")).rules
    expect(base(bar, ".top-bar__activity").flex).toBe("none")
    expect(base(bar, ".top-bar__mode").flex).toBe("none")
    expect(base(bar, ".top-bar__title")["min-inline-size"]).toBe("min(12ch, 100%)")
    expect(base(bar, ".atelier-tabs__tab")["white-space"]).toBe("nowrap")
  })

  test("side columns never shrink below their content, below 1600px the connection label collapses and below 1100px the view switch takes its own row", async () => {
    const bar = (await ui("top-bar.css")).rules
    expect(base(bar, ".top-bar")).toMatchObject({ display: "flex", "block-size": "65px", "min-block-size": "65px" })
    expect(base(bar, ".atelier-tabs")).toMatchObject({ position: "absolute", "inline-size": "339px", "block-size": "42px" })
    expect(at(bar, ".top-bar__end .remote-connection-label", "@media (max-width: 1599px)").display).toBe("none")
    expect(at(bar, ".top-bar", "@media (max-width: 1099px)")["grid-template-columns"]).toBe("minmax(min-content, 1fr) auto")
    expect(at(bar, ".top-bar__middle", "@media (max-width: 1099px)")).toMatchObject({ "grid-row": "2", "grid-column": "1 / -1" })
    expect(base(bar, ".top-bar__end > .project-context-toggle").flex).toBe("none")
  })

  test("a sheet kicker ellipsizes as a block, never clips mid-word, and a gate column keeps 20rem", async () => {
    const board = (await ui("board.css")).rules
    const kicker = base(board, ".board-sheet__kicker")
    expect(kicker.display).toBeUndefined()
    expect(kicker["text-overflow"]).toBe("ellipsis")
    expect(kicker["min-inline-size"]).toBe("0")
    expect(board.some((rule) => rule.header === ".board-sheet__more" && rule.conditions.includes("@container sheet (max-inline-size: 22rem)") && rule.declarations.display === "none")).toBe(true)
    expect(board.some((rule) => rule.declarations["grid-template-columns"]?.includes("minmax(20rem, .94fr)"))).toBe(true)
  })

  test("every Session view stays visible through the floating composer gutters, and the Canvas dock sits on frosted glass", async () => {
    const board = (await ui("board.css")).rules
    expect(board.some((rule) => rule.header.includes(':has(> .composer-resident:not(.route-panel--idle)) > .workspace__scroll'))).toBe(false)
    const composer = (await ui("composer.css")).rules
    const glass = composer.filter((rule) => rule.header.startsWith(":is(.canvas__dock .minimap, .canvas__dock .board-zoom"))
    expect(glass.every((rule) => !rule.header.includes("composer"))).toBe(true)
    expect(glass.find((rule) => rule.conditions.length === 0)?.declarations).toMatchObject({ background: "color-mix(in srgb, var(--yc-plane-sheet) 90%, transparent)", "box-shadow": "var(--yc-elevation-glass)" })
    expect(glass.find((rule) => rule.conditions.some((condition) => condition.startsWith("@supports")))?.declarations).toMatchObject({ background: "color-mix(in srgb, var(--yc-plane-sheet) 72%, transparent)", "backdrop-filter": "blur(18px) saturate(1.2)" })
    expect(glass.find((rule) => rule.conditions.includes("@media (forced-colors: active)"))?.declarations).toMatchObject({ background: "Canvas", "backdrop-filter": "none" })
    expect(glass.find((rule) => rule.conditions.includes("@media (prefers-reduced-transparency: reduce)"))?.declarations.background).toBe("var(--yc-plane-sheet)")
    expect(base(composer, ".app--conversation.app--selected .workspace__main > .composer-resident:not(.route-panel--idle)::before").background).toBeUndefined()
    expect(base(board, ".canvas")["padding"]).not.toContain("clearance")
  })
})

describe("Pending decision wires (R14)", () => {
  const loops = (rules: readonly Rule[]) => rules.filter((rule) => (rule.declarations.animation ?? "").includes("infinite"))

  test("flow, breathing glow and the gate halo loop only under the live Canvas, and rest static otherwise", async () => {
    const board = (await ui("board.css")).rules
    const pendingLoops = loops(board).filter((rule) => rule.header.includes('data-tone="pending"') || rule.header.includes("canvas__arrowhead") || rule.header.includes('data-kind="gate"'))
    expect(pendingLoops.length).toBe(5)
    for (const rule of pendingLoops) expect(rule.header).toStartWith(".canvas[data-live]")
    expect(base(board, ".canvas__wire-glow").opacity).toBeDefined()
    expect(base(board, ".canvas__wire-halo").opacity).toBeDefined()
    expect(base(board, '.canvas__wire[data-tone="pending"] .canvas__wire-path')["stroke-dasharray"]).toBe("7 6")
  })

  test("a settled wire fades out over the effect duration and animations off stops glow, halo and gate halo", async () => {
    const board = (await ui("board.css")).rules
    expect(base(board, ".canvas__wire[data-leaving]").animation).toContain("var(--yc-motion-effect-dur)")
    const off = board.find((rule) => rule.header.includes('[data-animations="off"]'))
    for (const part of [".canvas__wire-glow", ".canvas__wire-halo", ".canvas__wire-spark", ".canvas__arrowhead path", '.board-sheet[data-kind="gate"]', ".needs-you", ".canvas__wire[data-leaving]"]) expect(off?.header).toContain(part)
  })

  test("Needs you and its count are plain amber text, never a pill (root R16)", async () => {
    const board = (await ui("board.css")).rules
    expect(base(board, ".needs-you")).toMatchObject({ border: "0", "border-radius": "0", background: "transparent", "box-shadow": "none", animation: "none", "font-variant-numeric": "tabular-nums" })
    expect(base(board, ".needs-you__count")).toMatchObject({ "border-radius": "0", background: "transparent", color: "var(--yc-warning-ink)" })
  })
})
