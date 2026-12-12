import { expect, test } from "bun:test"
import { declarationsWhere, readStylesheet } from "../../styles/css-rules"

test("Atelier model incidents use serif headings and open details with guidance in a recess", async () => {
  const sheet = await readStylesheet("../remote/ui/model-incidents.css")
  const base = (header: string) => declarationsWhere(sheet, (rule) => rule.header === header && rule.conditions.length === 0)
  expect(base(".incidents__head h2").font).toContain("var(--yc-font-serif)")
  expect(base(".incidents__detail")).toMatchObject({ background: "transparent", "border-block-start": "var(--yc-border-width) solid var(--yc-line-divider)" })
  expect(base(".incidents__preview").background).toBe("var(--yc-plane-recess)")
  const source = await Bun.file(new URL("./model-incidents.tsx", import.meta.url)).text()
  expect(source).toContain('class="usage-toggle incidents__range" role="group" aria-label="Incident range"')
})
