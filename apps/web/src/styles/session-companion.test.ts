import { expect, test } from "bun:test"
import { declarationsWhere, readStylesheet, type Stylesheet } from "./css-rules"

const rule = (sheet: Stylesheet, selector: string) => declarationsWhere(sheet, (entry) => entry.header === selector && !entry.conditions.length)

test("the companion header uses chrome, its title uses the heading face, and absent status does not reserve a row", async () => {
  const css = await readStylesheet("remote.css")
  expect(rule(css, ".companion__header")).toMatchObject({ background: "var(--yc-plane-chrome)", "min-block-size": "var(--yc-control-h-dense)" })
  expect(rule(css, ".companion__header > .rl-pane-kicker").font).toContain("var(--yc-font-serif)")
  expect(rule(css, ".companion > .session-status--metadata:not(:has(> *))").display).toBe("none")
  expect(rule(css, ".companion .companion__tabs.rl-pane-tabs")["flex-wrap"]).toBe("wrap")
})

test("Activity and Running use open lists without an independent vertical scrollport", async () => {
  const css = await readStylesheet("../remote/ui/team-view.css")
  expect(rule(css, ".companion .team-view__list")).toMatchObject({ "max-block-size": "none", overflow: "visible" })
  expect(rule(css, ".companion #companion-running .team-view__task")["min-block-size"]).toBe("0")
})

test("Changes keeps its file disclosures on the sheet and only scrolls diffs horizontally", async () => {
  const css = await readStylesheet("../remote/ui/file-change-card.css")
  expect(rule(css, ".companion .file-change-card")).toMatchObject({ background: "transparent", "border-radius": "0" })
  expect(rule(css, ".companion .file-change-card__file")["border-block-start"]).toBe("1px solid var(--yc-line-divider)")
  expect(rule(css, ".companion .file-change-card__diff")).toMatchObject({ "max-block-size": "none", "overflow-x": "auto" })
})

test("Context uses a compact token figure and an unboxed Compact action", async () => {
  const css = await readStylesheet("workspace-shell.css")
  expect(rule(css, "#companion-context .companion__context-total").font).toContain("var(--yc-size-md)")
  expect(rule(css, ".rl-context-panel .rl-btn")).toMatchObject({ border: "0", background: "transparent", "min-block-size": "var(--yc-control-h-dense)" })
})
