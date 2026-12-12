import { expect, test } from "bun:test"
import { declarationsWhere, readStylesheet } from "../../styles/css-rules"

test("Atelier Swarm monitor keeps open rows and marks the selected view with a cobalt underline", async () => {
  const sheet = await readStylesheet("../remote/ui/swarm-pane.css")
  const base = (header: string) => declarationsWhere(sheet, (rule) => rule.header === header && rule.conditions.length === 0)
  expect(base('.swarm-pane__tabs button[aria-selected="true"]')).toMatchObject({ "box-shadow": "inset 0 -1.5px 0 var(--yc-accent-graphic)", "font-weight": "var(--yc-weight-semibold)" })
  expect(base('.swarm-pane__tabs button[aria-selected="true"]').background).toBeUndefined()
  expect(base(".swarm-pane__item")["border-block-start"]).toBe("var(--yc-border-width) solid var(--yc-line-divider)")
  expect(base(".swarm-pane__item").background).toBeUndefined()
  expect(base(".swarm-pane__node").background).toBe("var(--yc-plane-sheet)")
})
