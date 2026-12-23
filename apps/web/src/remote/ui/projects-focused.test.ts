import { expect, test } from "bun:test"
import { parseStylesheet } from "../../styles/css-rules"

test("a focused Project screen keeps its pane at every width", async () => {
  const rules = parseStylesheet("access-pages.css", await Bun.file(new URL("./access-pages.css", import.meta.url)).text()).rules
  const shown = rules.filter(rule => rule.header === ".projects--focused .projects-detail" && rule.declarations.display === "grid")
  expect(shown.map(rule => rule.conditions.length)).toContain(0)
})
