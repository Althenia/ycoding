import { expect, test } from "bun:test"
import { declarationsWhere, readStylesheet } from "../../styles/css-rules"

test("Atelier pending tray separates open rows without losing the stacked closed sheet", async () => {
  const sheet = await readStylesheet("../remote/ui/pending-tray.css")
  const rules = (header: string) => declarationsWhere(sheet, (rule) => rule.header === header)
  expect(rules(".pending-tray__item + .pending-tray__item")["border-block-start"]).toBe("var(--yc-border-width) solid var(--yc-line-divider)")
  expect(rules(".pending-tray").background).toBe("var(--yc-plane-sheet)")
  expect(rules(".pending-tray:not([data-expanded]):has(.pending-tray__toggle)")["box-shadow"]).toContain("var(--yc-line-subtle)")
})
