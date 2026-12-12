import { expect, test } from "bun:test"
import { declarationsWhere, readStylesheet } from "../../styles/css-rules"

test("Atelier palette underlines matched letters and keeps shortcut text bare", async () => {
  const sheet = await readStylesheet("../remote/ui/command-palette.css")
  const base = (header: string) => declarationsWhere(sheet, (rule) => rule.header === header && rule.conditions.length === 0)
  expect(base(".command-palette__match")).toMatchObject({ "text-decoration": "underline", background: "transparent" })
  expect(base(".command-palette__keys").font).toContain("var(--yc-font-mono)")
  expect(base(".command-palette__keys").border).toBeUndefined()
})
