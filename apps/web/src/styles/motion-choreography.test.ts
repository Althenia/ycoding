import { describe, expect, test } from "bun:test"
import { parseStylesheet, readStylesheet, type Rule } from "./css-rules"

const ui = async (name: string) => (await parseStylesheet(name, await Bun.file(new URL(`../remote/ui/${name}`, import.meta.url)).text())).rules
const rule = (rules: readonly Rule[], selector: string, conditions: readonly string[] = []) =>
  rules.filter((entry) => entry.header.split(/,(?![^(]*\))/).map((part) => part.trim()).includes(selector) && entry.conditions.join() === conditions.join()).reduce((all, entry) => ({ ...all, ...entry.declarations }), {} as Record<string, string>)
const keyframe = (rules: readonly Rule[], name: string, step = "from") => rules.find((entry) => entry.header === step && entry.conditions.includes(`@keyframes ${name}`))?.declarations ?? {}

describe("Motion choreography (W171)", () => {
  test("the incoming view travels sideways in tab order on top of the W149 rise, scaled by the motion token", async () => {
    const rise = keyframe(await ui("board.css"), "sheet-rise")
    expect(rise.translate).toBe("calc(12px * var(--view-shift, 0) * var(--yc-motion-travel)) calc(4px * var(--yc-motion-travel))")
    expect(rise.transform).toBeUndefined()
    const focus = keyframe(await ui("transcript-nav.css"), "view-arrive")
    expect(focus.translate).toBe("calc(12px * var(--view-shift, 0) * var(--yc-motion-travel)) 0")
    expect(rule(await ui("transcript-nav.css"), ".transcript-navigation .transcript").animation).toBe("yc-motion-fade var(--yc-motion-effect-dur) var(--yc-ease-entrance) backwards, view-arrive var(--yc-motion-spatial-dur) var(--yc-ease-quint-out) backwards")
  })

  test("the view tab indicator glides on the spatial duration with the quint ease", async () => {
    const ready = rule(await ui("top-bar.css"), ".atelier-tabs__indicator--ready")
    expect(ready.transition).toContain("translate var(--yc-motion-spatial-dur) var(--yc-ease-quint-out)")
    expect(ready.transition).toContain("inline-size var(--yc-motion-spatial-dur) var(--yc-ease-quint-out)")
  })

  test("controls and cards answer a press by scaling with the travel token and settle back with the settle ease", async () => {
    const button = (await parseStylesheet("button.css", await Bun.file(new URL("../ui/button.css", import.meta.url)).text())).rules
    const press = "calc(1 - 0.03 * var(--yc-motion-travel))", settle = "scale var(--yc-motion-feedback-dur) var(--yc-ease-settle)"
    expect(rule(button, ".button:active:not(:disabled)").scale).toBe(press)
    expect(rule(button, ".button").transition).toContain(settle)
    const controls = [["top-bar.css", ".atelier-tabs__tab", ".atelier-tabs__tab:active"], ["reading-room.css", ".reader-switch button", ".reader-switch button:active"],
      ["reading-room.css", ".reader-panel__grip", ".reader-panel__bar button:active:not(:disabled)"], ["team-view.css", ".team-view__icon", ".team-view__icon:active:not(:disabled)"]] as const
    for (const [file, resting, pressed] of controls) {
      const rules = await ui(file)
      expect(rule(rules, pressed).scale, pressed).toBe(press)
      expect(rule(rules, resting).transition, resting).toContain(settle)
    }
    const board = await ui("board.css")
    expect(rule(board, '.sheet.board-sheet:not([data-kind="gate"]):active').scale).toBe("calc(1 - 0.015 * var(--yc-motion-travel))")
    expect(rule(board, ".sheet.board-sheet").transition).toContain("var(--yc-ease-settle)")
  })

  test("workbench panels enter from their docked edge or scale up when floating, using only transform and opacity", async () => {
    const room = await ui("reading-room.css")
    expect(keyframe(room, "panel-from-left").translate).toBe("calc(-12px * var(--yc-motion-travel)) 0")
    expect(keyframe(room, "panel-from-right").translate).toBe("calc(12px * var(--yc-motion-travel)) 0")
    expect(keyframe(room, "panel-from-bottom").translate).toBe("0 calc(12px * var(--yc-motion-travel))")
    expect(keyframe(room, "panel-float-in").scale).toBe("calc(1 - 0.02 * var(--yc-motion-travel))")
    expect(rule(room, '.reader-panel[data-mode="docked"][data-edge="left"]').animation).toBe("yc-motion-fade var(--yc-motion-effect-dur) var(--yc-motion-ease) backwards, panel-from-left var(--yc-motion-spatial-dur) var(--yc-ease-quint-out) backwards")
    expect(rule(room, '.reader-panel[data-mode="floating"]').animation).toBe("yc-motion-fade var(--yc-motion-effect-dur) var(--yc-motion-ease) backwards, panel-float-in var(--yc-motion-spatial-dur) var(--yc-ease-quint-out) backwards")
    for (const name of ["panel-from-left", "panel-from-right", "panel-from-bottom", "panel-float-in"]) {
      expect(Object.keys(keyframe(room, name)).every((property) => ["translate", "scale", "opacity"].includes(property)), name).toBe(true)
    }
  })
})

describe("Workbench panel bar and Session groups (W172)", () => {
  test("the panel bar is one row with a sentence-case title and same-size ghost icon actions", async () => {
    const room = await ui("reading-room.css")
    const title = rule(room, ".reader-panel__bar h2")
    expect(title["text-transform"]).toBe("none")
    expect(title.font).toBe("var(--yc-weight-semibold) var(--yc-size-sm)/var(--yc-leading-sm) var(--yc-font-sans)")
    expect(rule(room, ".reader-panel__bar")).toMatchObject({ "min-block-size": "var(--yc-control-h-dense)", "flex-wrap": "nowrap", gap: "var(--yc-space-1)" })
    const action = rule(room, ".reader-panel__bar .new-session__trigger")
    expect(action).toMatchObject({ background: "transparent", color: "var(--yc-accent-ink)", "inline-size": "var(--yc-control-h-dense)", "block-size": "var(--yc-control-h-dense)" })
  })

  test("a Session group heading is readable sentence case with a tertiary mono detail line, never an all-caps path", async () => {
    const remote = (await readStylesheet("remote.css")).rules
    expect(rule(remote, ".session-list__group")["text-transform"]).toBeUndefined()
    expect(rule(remote, ".session-list__group-label").font).toBe("var(--yc-weight-semibold) var(--yc-size-xs)/var(--yc-leading-xs) var(--yc-font-sans)")
    expect(rule(remote, ".session-list__group-detail")).toMatchObject({ color: "var(--yc-ink-tertiary)", "white-space": "nowrap", "text-overflow": "ellipsis", direction: "rtl" })
  })
})
