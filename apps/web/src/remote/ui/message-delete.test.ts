import { expect, test } from "bun:test"
import { declarationsWhere, readStylesheet } from "../../styles/css-rules"

test("Atelier Delete opens anchored paper with a plain destructive action", async () => {
  const sheet = await readStylesheet("../remote/ui/message-delete.css")
  const base = (header: string) => declarationsWhere(sheet, (rule) => rule.header === header && rule.conditions.length === 0)
  expect(base(".message-delete__menu")).toMatchObject({ position: "absolute", "inset-block-end": "100%", "box-shadow": "var(--yc-elevation-float)", "border-radius": "var(--yc-radius-sheet)" })
  expect(base(".message-delete__menu button").color).toBe("var(--yc-danger-ink)")
})
