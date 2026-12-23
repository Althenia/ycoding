import { expect, test } from "bun:test"
import { declarationsWhere, readStylesheet } from "../../styles/css-rules"

test("the orbit ring is drawn inside the composer body so it never adds scrollable overflow", async () => {
  const sheet = await readStylesheet("../remote/ui/composer.css")
  const rule = declarationsWhere(sheet, (entry) => entry.header === ".app .composer .composer-glow::before, .app .composer .composer-glow::after" && entry.conditions.length === 0)
  expect(rule.inset).toBe("0")
})

test("with reduced motion the orbit ring stands still although the workbench starts it with a stronger selector", async () => {
  const sheet = await readStylesheet("../remote/ui/composer.css")
  const rule = declarationsWhere(sheet, (entry) => entry.header === ".app .composer .composer-glow" && entry.conditions.includes("@media (prefers-reduced-motion: reduce)"))
  expect(rule.animation).toBe("none")
})
