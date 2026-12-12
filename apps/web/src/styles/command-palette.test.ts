import { describe, expect, test } from "bun:test"
import { declarationsWhere, parseStylesheet, readStylesheet, type Stylesheet } from "./css-rules"

const BREAKPOINTS = [360, 480, 640, 768, 1024, 1280, 1600] as const
const PHONE_LAYOUT_QUERY = "@media (max-width: 767px), (max-height: 599px) and (pointer: coarse)"

async function readPalette(): Promise<{ readonly sheet: Stylesheet; readonly source: string }> {
  const source = await Bun.file(new URL("../remote/ui/command-palette.css", import.meta.url)).text()
  return { sheet: parseStylesheet("command-palette.css", source), source }
}

const inCondition = (sheet: Stylesheet, selector: string, condition: string) =>
  declarationsWhere(sheet, (rule) => rule.header === selector && rule.conditions.includes(condition))
const base = (sheet: Stylesheet, selector: string) =>
  declarationsWhere(sheet, (rule) => rule.header === selector && rule.conditions.length === 0)

describe("command palette stylesheet", () => {
  test("rows are at least the touch hit area and the active row pairs a quiet fill with its cobalt bar", async () => {
    const { sheet } = await readPalette()
    expect(base(sheet, ".command-palette__option")["min-block-size"]).toBe("var(--yc-hit-min)")
    expect(base(sheet, ".command-palette__search")["min-block-size"]).toBe("var(--yc-hit-min)")
    expect(base(sheet, ".command-palette__option[data-active]")).toMatchObject({
      background: "var(--yc-plane-hover)",
      "border-inline-start-color": "var(--yc-accent-graphic)",
    })
    expect(base(sheet, ".command-palette__option")["border-radius"]).toBe("0")
  })

  test("the list is the only scroller and the search field stays above it", async () => {
    const { sheet } = await readPalette()
    expect(base(sheet, ".command-palette")).toMatchObject({ display: "grid", "grid-template-rows": "auto minmax(0, 1fr)", overflow: "hidden" })
    expect(base(sheet, ".command-palette__list")).toMatchObject({ "overflow-y": "auto", "overscroll-behavior": "contain", "min-block-size": "0" })
  })

  test("from 768px the palette is a bounded dialog with a fixed height", async () => {
    const { sheet } = await readPalette()
    const dialog = inCondition(sheet, ".overlay--command-palette .overlay__surface", "@media (min-width: 768px)")
    expect(dialog["inline-size"]).toBe("min(720px, calc(100vw - 2 * var(--yc-gutter)))")
    expect(dialog["block-size"]).toBe("min(560px, 80vh)")
  })

  test("on the phone layout the palette is a content-sized sheet capped by the visual viewport", async () => {
    const { sheet } = await readPalette()
    const surface = inCondition(sheet, ".overlay--command-palette .overlay__surface", PHONE_LAYOUT_QUERY)
    expect(surface).toMatchObject({
      "inset-block-start": "auto",
      "inset-block-end": "max(env(safe-area-inset-bottom), calc(100dvh - (var(--command-palette-top, 0px) + var(--command-palette-height, 100dvh))))",
      "inset-inline": "0",
      translate: "none",
      "inline-size": "100%",
      "block-size": "auto",
      "max-block-size": "calc(var(--command-palette-height, 100dvh) - env(safe-area-inset-top) - env(safe-area-inset-bottom))",
      "border-radius": "0",
      overflow: "hidden",
    })
    expect(surface["block-size"]).not.toContain("100vh")
    expect(surface["max-block-size"]).not.toContain("100vh")
    expect(inCondition(sheet, ".overlay--command-palette .command-palette__list", PHONE_LAYOUT_QUERY)).toMatchObject({ flex: "0 1 auto" })
    expect(inCondition(sheet, ".command-palette__description", PHONE_LAYOUT_QUERY)).toMatchObject({ "flex-basis": "100%", "white-space": "normal" })
  })

  test("the narrow top bar never hides the execution mode or an icon button", async () => {
    const top = parseStylesheet("top-bar.css", await Bun.file(new URL("../remote/ui/top-bar.css", import.meta.url)).text())
    const hidden = top.rules.filter((rule) => rule.conditions.includes("@media (max-width: 767px)") && rule.declarations.display === "none").flatMap((rule) => rule.header.split(",").map((part) => part.trim()))
    expect(hidden).not.toContain(".top-bar__mode")
    expect(hidden.filter((selector) => /palette|button--icon/.test(selector))).toEqual([])
  })

  test("palette, provider profiles and workspace identity group content without decorative rules", async () => {
    const { sheet } = await readPalette()
    const provider = parseStylesheet("provider-connect.css", await Bun.file(new URL("../remote/ui/provider-connect.css", import.meta.url)).text())
    const workspace = await readStylesheet("workspace-shell.css")
    for (const [source, selector] of [[sheet, ".command-palette__model-head"], [provider, ".provider-profile"], [workspace, ".app .rl-page .ws-host .ws-location"]] as const) {
      const declarations = declarationsWhere(source, rule => rule.header === selector)
      expect({ selector, boundaries: Object.keys(declarations).filter(property => property === "border" || property.startsWith("border-block")) }).toEqual({ selector, boundaries: [] })
    }
  })

  test("only declared breakpoints, and colors come from tokens", async () => {
    const { sheet, source } = await readPalette()
    for (const rule of sheet.rules) {
      for (const condition of rule.conditions) {
        if (condition === PHONE_LAYOUT_QUERY || condition === "@media (hover: hover)") continue
        const width = condition.match(/^@media \((min|max)-width: (\d+)px\)$/)
        expect({ condition, parsed: width !== null }).toEqual({ condition, parsed: true })
        const value = width![1] === "min" ? Number(width![2]) : Number(width![2]) + 1
        expect({ condition, declared: (BREAKPOINTS as readonly number[]).includes(value) }).toEqual({ condition, declared: true })
      }
    }
    expect(source).not.toMatch(/#[0-9a-fA-F]{3,8}\b|rgba?\(|hsla?\(/)
  })
})
