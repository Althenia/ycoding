import { describe, expect, test } from "bun:test"
import { parseStylesheet, type Rule } from "./css-rules"

const ui = async (name: string) => parseStylesheet(name, await Bun.file(new URL(`../remote/ui/${name}`, import.meta.url)).text())
const declarations = (rules: readonly Rule[], selector: string, conditions: readonly string[] = []) =>
  rules.filter((rule) => rule.header.split(",").map((part) => part.trim()).includes(selector) && rule.conditions.join("|") === conditions.join("|"))
    .reduce((all, rule) => ({ ...all, ...rule.declarations }), {} as Record<string, string>)

describe("segmented view navigation (v3 #top .tabs: centered 339x42 well, 3 equal text segments, no icons)", async () => {
  const bar = (await ui("top-bar.css")).rules

  test("the tab list is a centered 339x42 bordered grid well with a 4px inset and 12px radius", () => {
    expect(declarations(bar, ".atelier-tabs")).toMatchObject({
      position: "absolute",
      "inset-inline-start": "50%",
      translate: "-50% 0",
      display: "grid",
      "grid-template-columns": "repeat(3, minmax(0, 1fr))",
      "inline-size": "339px",
      "block-size": "42px",
      padding: "4px",
      gap: "2px",
      "border-radius": "12px",
      background: "var(--yc-plane-recess)",
      isolation: "isolate",
      border: "var(--yc-border-width) solid var(--yc-line-divider)",
    })
  })

  test("the moving mark is a raised sheet segment with a 9px radius and an accent hairline that sits behind the labels", () => {
    const mark = declarations(bar, ".atelier-tabs__indicator")
    expect(mark).toMatchObject({ "inset-block": "4px", "border-radius": "9px", "z-index": "-1", opacity: "0" })
    expect(mark.background).toContain("var(--yc-plane-sheet)")
    expect(mark.background).toContain("var(--yc-accent-graphic)")
    expect(mark.border).toContain("var(--yc-accent-graphic)")
    expect(mark["block-size"]).toBeUndefined()
    expect(declarations(bar, ".atelier-tabs__indicator--ready").transition).toContain("translate var(--yc-motion-spatial-dur)")
  })

  test("each segment is a 32px 15px Geist text label with no icons, tertiary ink, tight tracking and no uppercase", () => {
    const tab = declarations(bar, ".atelier-tabs__tab")
    expect(tab).toMatchObject({
      "min-block-size": "32px",
      "border-radius": "9px",
      color: "var(--yc-ink-tertiary)",
      "letter-spacing": "var(--yc-tracking-tight)",
      "justify-content": "center",
      "white-space": "nowrap",
    })
    expect(tab.font).toContain("15px")
    expect(tab.font).toContain("var(--yc-font-sans)")
    expect(tab["text-transform"]).toBeUndefined()
    expect(bar.filter((rule) => rule.header.includes(".atelier-tabs__icon"))).toEqual([])
  })

  test("the selected segment is bold ink and hover tints any segment", () => {
    expect(declarations(bar, '.atelier-tabs__tab[aria-selected="true"]')).toMatchObject({ color: "var(--yc-ink)", "font-weight": "var(--yc-weight-bold)" })
    expect(declarations(bar, ".atelier-tabs__tab:hover", ["@media (hover: hover)"]).color).toBe("var(--yc-ink)")
  })

  test("keyboard focus keeps the glow on the segment shape, and forced colors keep an outlined mark and an underlined label", () => {
    expect(declarations(bar, ".atelier-tabs__tab:focus-visible")).toMatchObject({ outline: "none", "box-shadow": "var(--yc-focus-glow)" })
    expect(declarations(bar, ".atelier-tabs__indicator", ["@media (forced-colors: active)"]).border).toBe("var(--yc-border-width) solid Highlight")
    expect(declarations(bar, '.atelier-tabs__tab[aria-selected="true"]', ["@media (forced-colors: active)"])["text-decoration"]).toBe("underline")
  })

  test("the reading-room breakpoint no longer spreads the segments apart", async () => {
    const reading = (await ui("reading-room.css")).rules
    expect(reading.filter((rule) => rule.header === ".top-bar .atelier-tabs" && "gap" in rule.declarations)).toEqual([])
  })

  test("compact widths return the tabs to flow and tighten sizing without clipping", () => {
    expect(declarations(bar, ".atelier-tabs", ["@media (max-width: 1099px)"])).toMatchObject({ position: "relative", "inset-inline-start": "auto", translate: "none" })
    expect(declarations(bar, ".atelier-tabs__tab", ["@media (max-width: 840px)"])).toMatchObject({ "font-size": "13px" })
    expect(declarations(bar, ".atelier-tabs__tab", ["@media (max-width: 700px)"])).toMatchObject({ "min-inline-size": "0", "min-block-size": "30px" })
    expect(declarations(bar, ".atelier-tabs__tab", ["@media (max-width: 400px)"])).toMatchObject({ "padding-inline": "7px", "font-size": "12px" })
  })
})
