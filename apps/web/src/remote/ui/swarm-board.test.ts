import { expect, test } from "bun:test"
import { declarationsWhere, readStylesheet } from "../../styles/css-rules"

test("Atelier Swarm execution uses serif section titles and open participant and task rows", async () => {
  const sheet = await readStylesheet("../remote/ui/swarm-board.css")
  const base = (header: string) => declarationsWhere(sheet, (rule) => rule.header === header && rule.conditions.length === 0)
  expect(base(".swarm-board h3").font).toContain("var(--yc-font-serif)")
  expect(base(".swarm-board__participant, .swarm-board__item")).toMatchObject({ "border-block-start": "var(--yc-border-width) solid var(--yc-line-divider)" })
  expect(base(".swarm-board__participant, .swarm-board__item").background).toBeUndefined()
  expect(base(".swarm-board__disclosure")).toMatchObject({ border: "0", background: "transparent" })
})
