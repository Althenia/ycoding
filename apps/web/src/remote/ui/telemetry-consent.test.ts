import { expect, test } from "bun:test"
import { parseStylesheet, type Rule } from "../../styles/css-rules"

const consentCssPath = new URL("./telemetry-consent.css", import.meta.url)

async function readConsentRules() {
  const source = await Bun.file(consentCssPath).text()
  return { source, rules: parseStylesheet("telemetry-consent.css", source).rules }
}

function declarationsFor(rules: readonly Rule[], selector: string, condition?: string) {
  const result: Record<string, string> = {}
  for (const rule of rules) {
    const selectors = rule.header.split(",").map((part) => part.trim())
    const matchesCondition =
      condition === undefined ? rule.conditions.length === 0 : rule.conditions.includes(condition)
    if (!selectors.includes(selector) || !matchesCondition) continue
    for (const [key, value] of Object.entries(rule.declarations)) result[key] = value
  }
  return result
}

test("telemetry-consent.css preserves consent choice visibility and prevents scroll-container top clipping", async () => {
  const { source, rules } = await readConsentRules()
  expect(source).not.toMatch(/display\s*:\s*none/)
  expect(source).not.toMatch(/visibility\s*:\s*hidden/)

  const base = declarationsFor(rules, ".telemetry-consent")
  expect(base.position).toBe("sticky")
  expect(base["inset-block-start"]).toBe("0")
  expect(base.flex).toBe("none")
  expect(base["box-sizing"]).toBe("border-box")
  expect(base["min-inline-size"]).toBe("0")
  expect(base["scroll-margin-block-start"]).toBe("var(--yc-space-4)")

  const settingsHost = declarationsFor(
    rules,
    ".app--settings .workspace__scroll:has(> .telemetry-consent):has(> .route-panel--active > .preferences)",
  )
  expect(settingsHost.display).toBe("flex")
  expect(settingsHost["flex-direction"]).toBe("column")

  const settingsPanel = declarationsFor(
    rules,
    ".app--settings .workspace__scroll:has(> .telemetry-consent) > .route-panel:has(> .preferences)",
  )
  expect(settingsPanel.flex).toBe("1 1 0")
  expect(settingsPanel["block-size"]).toBe("auto")
  expect(settingsPanel["min-block-size"]).toBe("0")

  const opsHost = declarationsFor(rules, ".workspace__scroll:has(> .telemetry-consent):has(> .op-page)")
  expect(opsHost.display).toBe("flex")
  expect(opsHost["flex-direction"]).toBe("column")

  const opsPanel = declarationsFor(rules, ".workspace__scroll:has(> .telemetry-consent) > .op-page")
  expect(opsPanel.flex).toBe("1 1 0")
  expect(opsPanel["block-size"]).toBe("auto")
  expect(opsPanel["min-block-size"]).toBe("0")
})

test("telemetry-consent.css keeps narrow-viewport consent actions legible without borders or raw colors", async () => {
  const { source, rules } = await readConsentRules()
  expect(source).not.toMatch(/#[0-9a-fA-F]{3,8}\b/)
  expect(source).not.toMatch(/border-inline-start|border-block-end/)

  const narrow = declarationsFor(rules, ".telemetry-consent", "@media (max-width: 767px)")
  expect(narrow["margin-block-start"]).toBe("0")
  expect(narrow["overflow-wrap"]).toBe("anywhere")

  const actions = declarationsFor(rules, ".telemetry-consent__actions", "@media (max-width: 767px)")
  expect(actions["flex-wrap"]).toBe("wrap")
})
