import { describe, expect, test } from "bun:test"
import { buildUsageDockSeries } from "./usage-dock-model"
import { USAGE_SCREEN_VIEWS, resolveUsageDockScreen, resolveUsageScreen, usageSectionVisibility } from "./usage-screens"

const dockCss = await Bun.file(new URL("./usage-dock.css", import.meta.url)).text()
const dockTsx = await Bun.file(new URL("./usage-dock.tsx", import.meta.url)).text()
const usageTsx = await Bun.file(new URL("./usage.tsx", import.meta.url)).text()

describe("unknown and unreported quota bars", () => {
  test("usage-dock.css overrides .usage-dock__quota-fill with --unknown so unreported quotas never render solid green", () => {
    const baseIndex = dockCss.indexOf(".usage-dock__quota-fill {")
    const unknownIndex = dockCss.indexOf(".usage-dock__quota-fill--unknown {")
    expect(baseIndex).toBeGreaterThan(-1)
    expect(unknownIndex).toBeGreaterThan(baseIndex)
    const unknownBlock = dockCss.slice(unknownIndex, dockCss.indexOf("}", unknownIndex) + 1)
    expect(unknownBlock).not.toContain("var(--yc-accent-graphic)")
    expect(unknownBlock).toContain("repeating-linear-gradient")
  })

  test("usage-dock.tsx marks unknown vs measured quota fills explicitly", () => {
    expect(dockTsx).toContain('data-quota-state="unknown"')
  })

  test("unreported spend and token series keep every bar value at 0", () => {
    const now = Date.UTC(2026, 11, 19, 12, 0)
    const tokenSeries = buildUsageDockSeries(
      { group: "day", scope: "backend", rows: [], rowCount: 0, total: { logical: 0, physical: 0, tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } }, helpers: 0, continued: 0, fallback: 0 } },
      "7d",
      "tokens",
      now,
      "UTC",
    )
    expect(tokenSeries.tokensMeasured).toBe(false)
    expect(tokenSeries.bars.every((bar) => bar.value === 0)).toBe(true)

    const costSeries = buildUsageDockSeries(
      { group: "day", scope: "backend", rows: [], rowCount: 0, total: { logical: 0, physical: 0, tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } }, helpers: 0, continued: 0, fallback: 0 } },
      "4w",
      "cost",
      now,
      "UTC",
    )
    expect(costSeries.anyPriced).toBe(false)
    expect(costSeries.totalCost).toBeUndefined()
    expect(costSeries.bars.every((bar) => bar.value === 0)).toBe(true)
  })
})

describe("usage deep links scope rendered report sections", () => {
  test("usage.tsx renders each report view selectively instead of stacking UsageDock and Provider limits on every route", () => {
    expect(usageTsx).toContain("usageSectionVisibility(")
    expect(usageTsx).toContain("<Show when={sections().dock}>")
    expect(usageTsx).toContain("<Show when={sections().overview}>")
    expect(usageTsx).toContain("<Show when={sections().quotas}>")
    expect(usageTsx).toContain("<Show when={sections().breakdown}>")
    expect(usageTsx).toContain("<Show when={sections().stats}>")
    expect(usageTsx).toContain("<Show when={sections().incidents}>")
  })

  test("usage.tsx and usage-dock.tsx read the initial #screen/... hash on mount so direct deep links open the exact report", () => {
    expect(usageTsx).toContain("parseScreenHash(")
    expect(dockTsx).toContain("parseScreenHash(")
  })

  test("every usage deep link ID 16, 17, 117..129 resolves to a valid preset or report view", () => {
    expect(resolveUsageDockScreen(16)).toEqual({ range: "7d", metric: "tokens", quotasOpen: false })
    expect(resolveUsageDockScreen(17)).toEqual({ range: "4w", metric: "cost", quotasOpen: true })
    for (let screen = 117; screen <= 129; screen += 1) {
      expect(resolveUsageScreen(screen)?.screen).toBe(screen)
    }
    expect(USAGE_SCREEN_VIEWS).toHaveLength(13)
  })

  test("usageSectionVisibility isolates every surface so quotas never leak onto unrelated reports", () => {
    expect(usageSectionVisibility("Dock")).toEqual({
      dock: true, overview: false, quotas: false, breakdown: false, stats: false, incidents: false,
    })
    expect(usageSectionVisibility("Overview")).toEqual({
      dock: false, overview: true, quotas: false, breakdown: false, stats: false, incidents: false,
    })
    expect(usageSectionVisibility("Usage")).toEqual({
      dock: false, overview: false, quotas: true, breakdown: false, stats: false, incidents: false,
    })
    expect(usageSectionVisibility("Stats")).toEqual({
      dock: false, overview: false, quotas: false, breakdown: false, stats: true, incidents: false,
    })
    expect(usageSectionVisibility("Incidents")).toEqual({
      dock: false, overview: false, quotas: false, breakdown: false, stats: false, incidents: true,
    })
    for (const view of ["Models", "Daily", "Hourly", "Monthly", "Sessions", "Projects", "Agents", "Prompts", "Tasks"] as const) {
      expect(usageSectionVisibility(view)).toEqual({
        dock: false, overview: false, quotas: false, breakdown: true, stats: false, incidents: false,
      })
    }
  })

  test("usage.tsx accepts optional projectKey for #123 Projects and scrolls/clears selection", () => {
    expect(resolveUsageScreen(123)?.view).toBe("Projects")
    expect(resolveUsageScreen(123)?.group).toBe("project")
    expect(usageTsx).toContain("readonly projectKey?: string")
    expect(usageTsx).toContain("props.screen === 123")
    expect(usageTsx).toContain("data-row-key")
    expect(usageTsx).toContain("scrollIntoView({ block: \"nearest\" })")
  })
})
