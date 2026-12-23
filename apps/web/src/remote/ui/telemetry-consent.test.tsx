import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { SharedWorkspaceFrame } from "./shared-workspace"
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

test("the consent card takes its own row above the working column, so no turn passes under it", async () => {
  const { source, rules } = await readConsentRules()
  expect(source).not.toMatch(/display\s*:\s*none/)
  expect(source).not.toMatch(/visibility\s*:\s*hidden/)
  expect(source).not.toMatch(/position\s*:\s*(sticky|fixed|absolute)/)
  expect(declarationsFor(rules, ".workspace:has(> .telemetry-consent)")["grid-template-rows"]).toBe("auto minmax(0, 1fr)")

  const html = renderToString(() => <SharedWorkspaceFrame topBar="top" workspaceLead={<section class="telemetry-consent">card</section>}><div class="workspace__scroll">turns</div></SharedWorkspaceFrame>)
  expect(html.indexOf("telemetry-consent")).toBeGreaterThan(-1)
  expect(html.indexOf("telemetry-consent")).toBeLessThan(html.indexOf("<main"))

  const shell = await Bun.file(new URL("./shell.tsx", import.meta.url)).text()
  expect(shell).toMatch(/workspaceLead=\{[^\n]*<ConsentNotice \/>/)
})

test("Newest prompt has a reserved strip of its own instead of floating over controls", async () => {
  const board = parseStylesheet("board.css", await Bun.file(new URL("./board.css", import.meta.url)).text()).rules
  const bar = declarationsFor(board, ".canvas__bar")
  expect(bar["block-size"]).toBe("var(--yc-control-h-dense)")
  expect(bar.flex).toBe("none")
  expect(bar.background).toBe("var(--yc-plane-canvas)")
  expect(declarationsFor(board, ".canvas > .canvas__bar")["margin-block-end"]).toBeUndefined()
  expect(declarationsFor(board, ".canvas__bar", "@media (pointer: coarse)")["block-size"]).toBe("var(--yc-hit-min)")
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
