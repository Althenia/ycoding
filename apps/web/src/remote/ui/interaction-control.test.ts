import { expect, test } from "bun:test"
import { declarationsWhere, readStylesheet } from "../../styles/css-rules"

test("Atelier interaction actions are plain with semantic Resume and Stop ink", async () => {
  const sheet = await readStylesheet("../remote/ui/interaction-control.css")
  const rules = (header: string) => declarationsWhere(sheet, (rule) => rule.header === header)
  expect(rules(".interaction-control__button")).toMatchObject({ border: "0", background: "transparent", "border-radius": "var(--yc-radius-control)" })
  expect(rules(".interaction-control__resume")).toEqual({ color: "var(--yc-accent-ink)" })
  expect(rules(".interaction-control__stop").color).toBe("var(--yc-danger-ink)")
})
